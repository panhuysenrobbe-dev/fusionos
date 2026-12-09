//! NetworkProvider: static QEMU IPv4, DNS, TCP, and bounded plain-HTTP fetch.
//!
//! This is deliberately a small asynchronous facade over smoltcp rather than a
//! browser navigation policy. The Browser continues to reject insecure URLs.

use super::{virtio_net, NetError, YieldOnce};
use crate::spinlock::IrqSpinLock;
use alloc::string::String;
use alloc::vec::Vec;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dns, tcp};
use smoltcp::time::Instant;
use smoltcp::wire::{DnsQueryType, HardwareAddress, IpAddress, IpCidr, Ipv4Address};

const QEMU_ADDRESS: Ipv4Address = Ipv4Address::new(10, 0, 2, 15);
const QEMU_GATEWAY: Ipv4Address = Ipv4Address::new(10, 0, 2, 2);
const QEMU_DNS: Ipv4Address = Ipv4Address::new(10, 0, 2, 3);
const FETCH_TIMEOUT_MS: u64 = 30_000;
const MAX_RESPONSE: usize = 1024 * 1024;

struct Inner {
    device: virtio_net::VirtioNet,
    iface: Interface,
    sockets: SocketSet<'static>,
    dns_handle: SocketHandle,
    tcp_handle: SocketHandle,
}

impl Inner {
    fn poll(&mut self) -> Result<(), NetError> {
        let now = Instant::from_millis(crate::timer::uptime_ms().min(i64::MAX as u64) as i64);
        self.iface.poll(now, &mut self.device, &mut self.sockets);
        if let Some(error) = self.device.take_fault() {
            Err(error)
        } else {
            Ok(())
        }
    }
}

/// An owned network stack. Its asynchronous methods yield without holding the
/// device lock, so timer interrupts remain enabled while I/O is pending.
pub struct NetworkProvider {
    inner: IrqSpinLock<Inner>,
}

impl NetworkProvider {
    /// Probe and initialize the first modern VirtIO-net PCI function, then
    /// configure smoltcp for QEMU's conventional user-network addresses.
    pub fn probe_qemu() -> Result<Self, NetError> {
        let mut device = virtio_net::probe()?.ok_or(NetError::NotPresent)?;
        let mac = device.mac();
        let mut config = Config::new(HardwareAddress::Ethernet(mac));
        config.random_seed = crate::timer::uptime_ms()
            ^ u64::from_le_bytes([
                mac.0[0], mac.0[1], mac.0[2], mac.0[3], mac.0[4], mac.0[5], 0xa2, 0x01,
            ]);
        let mut iface = Interface::new(config, &mut device, Instant::from_millis(0));
        iface.update_ip_addrs(|addresses| {
            addresses
                .push(IpCidr::new(IpAddress::Ipv4(QEMU_ADDRESS), 24))
                .expect("one static IPv4 address fits the interface")
        });
        iface
            .routes_mut()
            .add_default_ipv4_route(QEMU_GATEWAY)
            .map_err(|_| NetError::NoMemory)?;

        // These two sockets and their buffers live as long as the provider.
        // Reusing them avoids leaking a fresh TCP allocation on every fetch.
        let mut sockets = SocketSet::new(Vec::new());
        let dns_handle = sockets.add(dns::Socket::new(
            &[IpAddress::Ipv4(QEMU_DNS)],
            (0..4).map(|_| None).collect::<Vec<_>>(),
        ));
        let tcp_rx = alloc::boxed::Box::leak(alloc::vec![0u8; 16 * 1024].into_boxed_slice());
        let tcp_tx = alloc::boxed::Box::leak(alloc::vec![0u8; 4096].into_boxed_slice());
        let tcp_handle = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(tcp_rx),
            tcp::SocketBuffer::new(tcp_tx),
        ));
        Ok(Self {
            inner: IrqSpinLock::new(Inner {
                device,
                iface,
                sockets,
                dns_handle,
                tcp_handle,
            }),
        })
    }

    /// Actual device-completed packet counts for QEMU diagnostics.
    pub fn packet_counts(&self) -> (u64, u64) {
        self.inner.lock().device.packet_counts()
    }

    async fn resolve_ipv4(&self, host: &str) -> Result<Ipv4Address, NetError> {
        if let Ok(address) = host.parse::<Ipv4Address>() {
            return Ok(address);
        }
        let dns_handle = self.inner.lock().dns_handle;
        let started = crate::timer::uptime_ms();
        let mut query = None;
        loop {
            if crate::timer::uptime_ms().saturating_sub(started) >= FETCH_TIMEOUT_MS {
                if let Some(handle) = query {
                    self.inner
                        .lock()
                        .sockets
                        .get_mut::<dns::Socket>(dns_handle)
                        .cancel_query(handle);
                }
                return Err(NetError::Timeout);
            }
            let outcome = {
                let mut guard = self.inner.lock();
                let inner = &mut *guard;
                if query.is_none() {
                    let context = inner.iface.context();
                    let socket = inner.sockets.get_mut::<dns::Socket>(dns_handle);
                    query = Some(
                        socket
                            .start_query(context, host, DnsQueryType::A)
                            .map_err(|_| NetError::Dns)?,
                    );
                }
                inner.poll()?;
                let socket = inner.sockets.get_mut::<dns::Socket>(dns_handle);
                match socket.get_query_result(query.expect("DNS query initialized")) {
                    Ok(addresses) => Some(Ok(addresses)),
                    Err(dns::GetQueryResultError::Pending) => None,
                    Err(dns::GetQueryResultError::Failed) => Some(Err(NetError::Dns)),
                }
            };
            if let Some(result) = outcome {
                let addresses = result?;
                return addresses
                    .iter()
                    .find_map(|address| match address {
                        IpAddress::Ipv4(address) => Some(*address),
                        #[allow(unreachable_patterns)]
                        _ => None,
                    })
                    .ok_or(NetError::Dns);
            }
            YieldOnce(false).await;
        }
    }

    /// Fetch an HTTP URL and return only the decoded response body.
    /// HTTPS/TLS is rejected explicitly and is not emulated or downgraded.
    pub async fn fetch_http(&self, url: &str) -> Result<Vec<u8>, NetError> {
        let target = HttpTarget::parse(url)?;
        let address = self.resolve_ipv4(&target.host).await?;
        let request = target.request();
        let tcp_handle = self.inner.lock().tcp_handle;
        let started = crate::timer::uptime_ms();
        let local_port = 49_152 + (crate::timer::uptime_ms() % 16_384) as u16;
        let mut connected = false;
        let mut sent = 0usize;
        let mut response = Vec::new();
        loop {
            if crate::timer::uptime_ms().saturating_sub(started) >= FETCH_TIMEOUT_MS {
                self.inner
                    .lock()
                    .sockets
                    .get_mut::<tcp::Socket>(tcp_handle)
                    .abort();
                return Err(NetError::Timeout);
            }
            let finished = {
                let mut guard = self.inner.lock();
                let inner = &mut *guard;
                inner.poll()?;
                let context = if !connected {
                    Some(inner.iface.context())
                } else {
                    None
                };
                let socket = inner.sockets.get_mut::<tcp::Socket>(tcp_handle);
                if !connected {
                    socket.abort();
                    socket
                        .connect(
                            context.expect("connection context reserved"),
                            (address, target.port),
                            local_port,
                        )
                        .map_err(|_| NetError::Connect)?;
                    connected = true;
                }
                if sent < request.len() && socket.may_send() {
                    sent += socket
                        .send_slice(&request[sent..])
                        .map_err(|_| NetError::Io)?;
                }
                if socket.may_recv() {
                    let mut chunk = [0u8; 2048];
                    let count = socket.recv_slice(&mut chunk).map_err(|_| NetError::Io)?;
                    if response.len().saturating_add(count) > MAX_RESPONSE {
                        return Err(NetError::ResponseTooLarge);
                    }
                    response.extend_from_slice(&chunk[..count]);
                }
                if sent == request.len() && !socket.may_recv() {
                    true
                } else if connected && socket.state() == tcp::State::Closed {
                    return Err(NetError::Connect);
                } else {
                    false
                }
            };
            if finished {
                let mut guard = self.inner.lock();
                let inner = &mut *guard;
                inner.sockets.get_mut::<tcp::Socket>(tcp_handle).close();
                return parse_http_response(&response);
            }
            YieldOnce(false).await;
        }
    }
}

struct HttpTarget {
    host: String,
    port: u16,
    path: String,
}

impl HttpTarget {
    fn parse(url: &str) -> Result<Self, NetError> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            if url.starts_with("https://") {
                NetError::UnsupportedScheme
            } else {
                NetError::InvalidUrl
            }
        })?;
        let (authority, source_path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.is_empty() || authority.contains('@') || authority.contains('[') {
            return Err(NetError::InvalidUrl);
        }
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) if !port.contains(':') => {
                (host, port.parse::<u16>().map_err(|_| NetError::InvalidUrl)?)
            }
            Some(_) => return Err(NetError::InvalidUrl),
            None => (authority, 80),
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            return Err(NetError::InvalidUrl);
        }
        let mut path = String::from("/");
        path.push_str(source_path.split('#').next().unwrap_or(""));
        Ok(Self {
            host: String::from(host),
            port,
            path,
        })
    }

    fn request(&self) -> Vec<u8> {
        let host = if self.port == 80 {
            self.host.clone()
        } else {
            alloc::format!("{}:{}", self.host, self.port)
        };
        alloc::format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: fusionOS-A2\r\nAccept: text/plain,text/html\r\nConnection: close\r\n\r\n",
            self.path,
            host
        )
        .into_bytes()
    }
}

fn parse_http_response(response: &[u8]) -> Result<Vec<u8>, NetError> {
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or(NetError::BadResponse)?;
    let headers =
        core::str::from_utf8(&response[..header_end]).map_err(|_| NetError::BadResponse)?;
    let mut lines = headers.split("\r\n");
    let status_line = lines.next().ok_or(NetError::BadResponse)?;
    let mut status_parts = status_line.split_whitespace();
    let version = status_parts.next().ok_or(NetError::BadResponse)?;
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err(NetError::BadResponse);
    }
    let status = status_parts
        .next()
        .ok_or(NetError::BadResponse)?
        .parse::<u16>()
        .map_err(|_| NetError::BadResponse)?;
    if !(200..300).contains(&status) {
        return Err(NetError::HttpStatus(status));
    }
    let mut chunked = false;
    let mut content_length = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("transfer-encoding") {
                chunked = value.trim().eq_ignore_ascii_case("chunked");
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| NetError::BadResponse)?,
                );
            }
        }
    }
    let body = &response[header_end + 4..];
    if chunked {
        decode_chunked(body)
    } else if let Some(length) = content_length {
        if body.len() < length {
            Err(NetError::BadResponse)
        } else {
            Ok(Vec::from(&body[..length]))
        }
    } else {
        Ok(Vec::from(body))
    }
}

fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut output = Vec::new();
    loop {
        let line_end = input
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or(NetError::BadResponse)?;
        let size_text =
            core::str::from_utf8(&input[..line_end]).map_err(|_| NetError::BadResponse)?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or(""), 16)
            .map_err(|_| NetError::BadResponse)?;
        input = &input[line_end + 2..];
        if size == 0 {
            return Ok(output);
        }
        if input.len() < size + 2 || &input[size..size + 2] != b"\r\n" {
            return Err(NetError::BadResponse);
        }
        if output.len().saturating_add(size) > MAX_RESPONSE {
            return Err(NetError::ResponseTooLarge);
        }
        output.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
}
