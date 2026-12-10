//! Browser engine: URL parsing, the address-bar ("omnibox") rules, per-tab
//! history stacks, tab management and the navigation state machine.
//!
//! Everything here is plain data + logic: no drawing, no I/O, no clocks.
//! It needs only `core` + `alloc` (String, Vec), so it runs on bare metal.
//!
//! Ported from Suna's in-app browser (`web/js/095-browse.js`):
//! - `safe()`            -> [`Policy::check`] (https only, never an internal origin)
//! - typed web searches   -> [`OmniboxResult::SearchUnavailable`]
//! - popup blocker rule  -> [`Policy::block_popups`]
//! - `open()` / reload   -> [`Browser::navigate`] / [`Browser::reload`]
//!
//! Suna's web shell had a single frame and relied on the iframe's own history.
//! Tabs and the explicit back/forward stack are new here, because on fusionOS
//! nobody else keeps that state for us.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

// ---------------------------------------------------------------------------
// URL
// ---------------------------------------------------------------------------

/// The schemes the shell knows about. Anything else is kept verbatim so it can
/// be shown and refused by [`Policy`], not silently rewritten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scheme {
    Https,
    Http,
    /// `about:blank`, `about:newtab`: internal pages, never fetched.
    About,
    Other(String),
}

impl Scheme {
    fn as_str(&self) -> &str {
        match self {
            Scheme::Https => "https",
            Scheme::Http => "http",
            Scheme::About => "about",
            Scheme::Other(s) => s,
        }
    }
    fn default_port(&self) -> Option<u16> {
        match self {
            Scheme::Https => Some(443),
            Scheme::Http => Some(80),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    Empty,
    MissingScheme,
    InvalidScheme,
    MissingHost,
    InvalidHost,
    /// Internationalised (non-ASCII) host names need IDNA/Punycode conversion.
    /// That table-driven algorithm is not ported yet, so such hosts are refused
    /// and the omnibox falls back to a web search instead.
    NonAsciiHost,
    InvalidPort,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            UrlError::Empty => "empty address",
            UrlError::MissingScheme => "missing scheme",
            UrlError::InvalidScheme => "invalid scheme",
            UrlError::MissingHost => "missing host",
            UrlError::InvalidHost => "invalid host",
            UrlError::NonAsciiHost => "non-ASCII host names are not supported yet",
            UrlError::InvalidPort => "invalid port",
        };
        f.write_str(s)
    }
}

/// A parsed, normalised absolute URL.
///
/// Normalisation: scheme and host lower-cased, default port dropped, `.` and
/// `..` path segments resolved, unsafe bytes percent-encoded, user info
/// (`user:pass@`) removed so the address bar can never show a misleading host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: Scheme,
    pub host: String,
    pub port: Option<u16>,
    /// Always starts with `/` for http(s); the opaque part for `about:`.
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Url {
    /// The only internal page. It is rendered locally and never fetched.
    pub fn new_tab() -> Url {
        Url {
            scheme: Scheme::About,
            host: String::new(),
            port: None,
            path: String::from("newtab"),
            query: None,
            fragment: None,
        }
    }

    pub fn is_new_tab(&self) -> bool {
        self.scheme == Scheme::About && self.path == "newtab"
    }

    pub fn is_secure(&self) -> bool {
        self.scheme == Scheme::Https
    }

    /// Host as shown in the address bar when it is not being edited
    /// (Suna showed `x.host`: host plus a non-default port).
    pub fn display_host(&self) -> String {
        match self.port {
            Some(p) => format!("{}:{}", self.host, p),
            None => self.host.clone(),
        }
    }

    /// `scheme://host[:port]`, used for same-origin checks.
    pub fn origin(&self) -> String {
        match self.scheme {
            Scheme::About | Scheme::Other(_) => String::from("null"),
            _ => format!("{}://{}", self.scheme.as_str(), self.display_host()),
        }
    }

    /// True for `host` itself and any subdomain of it.
    pub fn host_is_or_under(&self, domain: &str) -> bool {
        let h = self.host.as_str();
        h == domain
            || (h.len() > domain.len()
                && h.ends_with(domain)
                && h.as_bytes()[h.len() - domain.len() - 1] == b'.')
    }

    pub fn parse(input: &str) -> Result<Url, UrlError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(UrlError::Empty);
        }
        let colon = s.find(':').ok_or(UrlError::MissingScheme)?;
        let scheme_raw = &s[..colon];
        if scheme_raw.is_empty()
            || !scheme_raw.as_bytes()[0].is_ascii_alphabetic()
            || !scheme_raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return Err(UrlError::InvalidScheme);
        }
        let scheme = match to_lower(scheme_raw).as_str() {
            "https" => Scheme::Https,
            "http" => Scheme::Http,
            "about" => Scheme::About,
            other => Scheme::Other(other.to_string()),
        };
        let rest = &s[colon + 1..];

        if scheme == Scheme::About {
            let (body, fragment) = split_once(rest, '#');
            return Ok(Url {
                scheme,
                host: String::new(),
                port: None,
                path: to_lower(body),
                query: None,
                fragment: fragment.map(|f| encode(f, FRAGMENT_SAFE)),
            });
        }

        let rest = rest.strip_prefix("//").ok_or(UrlError::MissingHost)?;
        // Authority ends at the first '/', '?' or '#'.
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        let tail = &rest[end..];

        // Drop user info: "https://good.com@evil.com" must show evil.com.
        let hostport = match authority.rfind('@') {
            Some(at) => &authority[at + 1..],
            None => authority,
        };
        let (host, port) = split_host_port(hostport)?;
        let host = normalise_host(host)?;
        let port = match port {
            Some(p) if Some(p) == scheme.default_port() => None,
            p => p,
        };

        let (before_frag, fragment) = split_once(tail, '#');
        let (raw_path, query) = split_once(before_frag, '?');
        let path = normalise_path(raw_path);

        Ok(Url {
            scheme,
            host,
            port,
            path,
            query: query.map(|q| encode(q, QUERY_SAFE)),
            fragment: fragment.map(|f| encode(f, FRAGMENT_SAFE)),
        })
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scheme == Scheme::About {
            write!(f, "about:{}", self.path)?;
        } else {
            write!(
                f,
                "{}://{}{}",
                self.scheme.as_str(),
                self.display_host(),
                self.path
            )?;
            if let Some(q) = &self.query {
                write!(f, "?{}", q)?;
            }
        }
        if let Some(fr) = &self.fragment {
            write!(f, "#{}", fr)?;
        }
        Ok(())
    }
}

fn to_lower(s: &str) -> String {
    s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

fn split_once(s: &str, c: char) -> (&str, Option<&str>) {
    match s.find(c) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

fn split_host_port(hp: &str) -> Result<(&str, Option<u16>), UrlError> {
    if hp.is_empty() {
        return Err(UrlError::MissingHost);
    }
    // IPv6 literal: [::1]:8080
    if let Some(stripped) = hp.strip_prefix('[') {
        let close = stripped.find(']').ok_or(UrlError::InvalidHost)?;
        let host = &hp[..close + 2];
        let after = &stripped[close + 1..];
        return match after.strip_prefix(':') {
            Some(p) => Ok((host, Some(parse_port(p)?))),
            None if after.is_empty() => Ok((host, None)),
            None => Err(UrlError::InvalidHost),
        };
    }
    match hp.rfind(':') {
        Some(i) => {
            let p = &hp[i + 1..];
            Ok((
                &hp[..i],
                if p.is_empty() {
                    None
                } else {
                    Some(parse_port(p)?)
                },
            ))
        }
        None => Ok((hp, None)),
    }
}

fn parse_port(p: &str) -> Result<u16, UrlError> {
    if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UrlError::InvalidPort);
    }
    let mut v: u32 = 0;
    for b in p.bytes() {
        v = v * 10 + (b - b'0') as u32;
    }
    if v == 0 || v > 65535 {
        return Err(UrlError::InvalidPort);
    }
    Ok(v as u16)
}

fn normalise_host(h: &str) -> Result<String, UrlError> {
    if h.is_empty() {
        return Err(UrlError::MissingHost);
    }
    if h.starts_with('[') {
        let inner = &h[1..h.len() - 1];
        if inner.is_empty()
            || !inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err(UrlError::InvalidHost);
        }
        return Ok(to_lower(h));
    }
    if !h.is_ascii() {
        return Err(UrlError::NonAsciiHost);
    }
    let h = to_lower(h.trim_end_matches('.'));
    if h.len() > 253 {
        return Err(UrlError::InvalidHost);
    }
    for label in h.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(UrlError::InvalidHost);
        }
    }
    Ok(h)
}

/// Resolve `.`/`..`, keep a trailing slash, percent-encode what must be.
fn normalise_path(raw: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let trailing = raw.ends_with('/') || raw.ends_with("/.") || raw.ends_with("/..");
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut p = String::from("/");
    for (i, seg) in out.iter().enumerate() {
        if i > 0 {
            p.push('/');
        }
        p.push_str(&encode(seg, PATH_SAFE));
    }
    if trailing && !out.is_empty() {
        p.push('/');
    }
    p
}

// Characters left as-is. '%' is kept so already-encoded input is not
// double-encoded.
const PATH_SAFE: &[u8] = b"-._~!$&'()*+,;=:@%";
const QUERY_SAFE: &[u8] = b"-._~!$&'()*+,;=:@/?%";
const FRAGMENT_SAFE: &[u8] = b"-._~!$&'()*+,;=:@/?%#";
fn encode(s: &str, safe: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || safe.contains(&b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Search provider + omnibox
// ---------------------------------------------------------------------------

/// The single configurable search seam. It intentionally has no provider URL:
/// the real provider is decided later, so search is visibly unavailable rather
/// than silently sending queries to a third party. No other search path exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchProvider;

/// What the address bar decided the typed text means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OmniboxResult {
    Address(Url),
    SearchUnavailable,
}

/// Turn typed text into an HTTPS address or an honest unavailable search.
/// Bare domains are upgraded to HTTPS; HTTP and every other scheme are parsed
/// verbatim so policy can refuse them with a visible reason.
pub fn resolve_input(input: &str, _search: &SearchProvider) -> Result<OmniboxResult, UrlError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(UrlError::Empty);
    }
    if s.contains("://") || s.starts_with("about:") {
        return Url::parse(s).map(OmniboxResult::Address);
    }
    if looks_like_host(s) {
        if let Ok(u) = Url::parse(&format!("https://{}", s)) {
            return Ok(OmniboxResult::Address(u));
        }
    }
    Ok(OmniboxResult::SearchUnavailable)
}

fn looks_like_host(s: &str) -> bool {
    if s.contains(char::is_whitespace) {
        return false;
    }
    let end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let hostport = &s[..end];
    let host = match hostport.rfind(':') {
        Some(i) if !hostport.starts_with('[') => {
            let p = &hostport[i + 1..];
            if !p.is_empty() && !p.bytes().all(|b| b.is_ascii_digit()) {
                return false; // "note: buy milk"
            }
            &hostport[..i]
        }
        _ => hostport,
    };
    if host == "localhost" || host.starts_with('[') {
        return true;
    }
    let mut labels = host.split('.');
    let count = host.split('.').count();
    if count < 2 || labels.any(|l| l.is_empty()) {
        return false;
    }
    let tld = host.rsplit('.').next().unwrap_or("");
    let ipv4 = count == 4
        && host
            .split('.')
            .all(|l| l.len() <= 3 && l.bytes().all(|b| b.is_ascii_digit()));
    ipv4 || (tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()))
}

// ---------------------------------------------------------------------------
// Policy (Suna's safe() + popup rule)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavError {
    BadInput(UrlError),
    /// Suna only ever opened https pages.
    Insecure,
    UnsupportedScheme,
    /// The address points at fusionOS itself (Suna: never its own origin).
    InternalOrigin,
    NoTab,
    NothingToGoTo,
    SearchUnavailable,
}

impl fmt::Display for NavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NavError::BadInput(e) => write!(f, "{}", e),
            NavError::Insecure => f.write_str("not a secure (https) address"),
            NavError::UnsupportedScheme => f.write_str("unsupported address type"),
            NavError::InternalOrigin => f.write_str("internal address"),
            NavError::NoTab => f.write_str("no tab"),
            NavError::NothingToGoTo => f.write_str("nothing to go to"),
            NavError::SearchUnavailable => f.write_str("web search is unavailable"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Policy {
    /// Suna's "pop-up blocker" setting (feat.adblock).
    pub block_popups: bool,
    /// Origins that belong to the OS itself and must never be opened as a web
    /// page (Suna refused `location.origin`).
    pub internal_origins: Vec<String>,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            block_popups: true,
            internal_origins: Vec::new(),
        }
    }
}

impl Policy {
    pub fn check(&self, url: &Url) -> Result<(), NavError> {
        match url.scheme {
            Scheme::About if url.is_new_tab() => return Ok(()),
            Scheme::About => return Err(NavError::UnsupportedScheme),
            Scheme::Https => {}
            Scheme::Http => return Err(NavError::Insecure),
            Scheme::Other(_) => return Err(NavError::UnsupportedScheme),
        }
        let origin = url.origin();
        if self.internal_origins.contains(&origin) {
            return Err(NavError::InternalOrigin);
        }
        Ok(())
    }

    pub fn block_popups(&self, _page: &Url) -> bool {
        self.block_popups
    }
}

// ---------------------------------------------------------------------------
// History stack
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: Url,
    pub title: String,
}

/// One tab's back/forward stack. `index` points at the current entry.
#[derive(Clone, Debug, Default)]
pub struct History {
    entries: Vec<HistoryEntry>,
    index: usize,
}

impl History {
    /// Oldest entries are dropped beyond this, so a long-lived tab cannot grow
    /// without bound in kernel memory.
    pub const MAX_ENTRIES: usize = 64;

    pub fn current(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.index)
    }
    pub fn current_mut(&mut self) -> Option<&mut HistoryEntry> {
        self.entries.get_mut(self.index)
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn can_back(&self) -> bool {
        !self.entries.is_empty() && self.index > 0
    }
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    /// A new navigation: forward entries are discarded (like every browser).
    /// Navigating to the exact current URL replaces instead of stacking.
    pub fn push(&mut self, url: Url) {
        if let Some(cur) = self.current() {
            if cur.url == url {
                return;
            }
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.index + 1);
        }
        let title = url.display_host();
        self.entries.push(HistoryEntry { url, title });
        if self.entries.len() > Self::MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.index = self.entries.len() - 1;
    }

    /// Redirects replace the current entry rather than adding one.
    pub fn replace(&mut self, url: Url) {
        match self.current_mut() {
            Some(e) => {
                e.title = url.display_host();
                e.url = url;
            }
            None => self.push(url),
        }
    }

    pub fn back(&mut self) -> Option<&Url> {
        if !self.can_back() {
            return None;
        }
        self.index -= 1;
        self.current().map(|e| &e.url)
    }

    pub fn forward(&mut self) -> Option<&Url> {
        if !self.can_forward() {
            return None;
        }
        self.index += 1;
        self.current().map(|e| &e.url)
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Idle,
    /// `progress` in permille when the loader reports it, else indeterminate.
    Loading {
        progress: Option<u16>,
    },
    Done,
    Failed(LoadError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    Network,
    Tls,
    Timeout,
    /// The loader cannot load pages at all (see [`StubLoader`]).
    Unsupported,
    Other(String),
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: TabId,
    pub history: History,
    pub state: LoadState,
    /// Bumped on every navigation; a load result carrying an older number is
    /// ignored (the user moved on before it finished).
    pub nav_seq: u32,
}

impl Tab {
    fn new(id: TabId) -> Tab {
        Tab {
            id,
            history: History::default(),
            state: LoadState::Idle,
            nav_seq: 0,
        }
    }
    pub fn url(&self) -> Option<&Url> {
        self.history.current().map(|e| &e.url)
    }
    pub fn title(&self) -> &str {
        self.history
            .current()
            .map(|e| e.title.as_str())
            .unwrap_or("")
    }
    pub fn is_loading(&self) -> bool {
        matches!(self.state, LoadState::Loading { .. })
    }
}

#[derive(Clone, Debug)]
pub struct TabManager {
    tabs: Vec<Tab>,
    active: usize,
    next_id: u32,
}

impl TabManager {
    pub const MAX_TABS: usize = 16;

    pub fn new() -> TabManager {
        TabManager {
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }
    pub fn len(&self) -> usize {
        self.tabs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
    pub fn active_index(&self) -> usize {
        self.active
    }
    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }
    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Opens a tab right after the active one and activates it.
    /// At the fixed 16-tab limit, the active tab is reused without growing state.
    pub fn open(&mut self) -> TabId {
        if self.tabs.len() >= Self::MAX_TABS {
            if let Some(t) = self.active() {
                return t.id;
            }
        }
        let id = TabId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let at = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.tabs.insert(at, Tab::new(id));
        self.active = at;
        id
    }

    /// Closes a tab. Returns true when it was the last one.
    /// The tab to the right takes over, else the one to the left.
    pub fn close(&mut self, id: TabId) -> bool {
        if let Some(i) = self.index_of(id) {
            self.tabs.remove(i);
            if self.tabs.is_empty() {
                self.active = 0;
                return true;
            }
            if i < self.active || self.active >= self.tabs.len() {
                self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
            }
        }
        self.tabs.is_empty()
    }

    pub fn activate(&mut self, id: TabId) -> bool {
        match self.index_of(id) {
            Some(i) => {
                self.active = i;
                true
            }
            None => false,
        }
    }

    /// Cycles through tabs (Ctrl+Tab / swipe on the tab strip).
    pub fn cycle(&mut self, forward: bool) {
        let n = self.tabs.len();
        if n > 1 {
            self.active = if forward {
                (self.active + 1) % n
            } else {
                (self.active + n - 1) % n
            };
        }
    }
}

impl Default for TabManager {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Loading: the seam to whatever actually fetches pages
// ---------------------------------------------------------------------------

/// A request for the host to load `url` into `tab`. The host answers later with
/// [`Browser::load_progress`] and [`Browser::load_finished`], echoing `seq`.
/// No threads, no async runtime: it works from a single-threaded event loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadRequest {
    pub tab: TabId,
    pub seq: u32,
    pub url: Url,
}

/// What a loader reports when a page is ready.
#[derive(Clone, Debug, Default)]
pub struct PageInfo {
    pub title: Option<String>,
    /// Set when the server redirected; replaces the history entry.
    pub final_url: Option<Url>,
}

/// Implemented by fusionOS's network stack, when there is one.
pub trait PageLoader {
    fn start(&mut self, req: &LoadRequest);
    fn cancel(&mut self, tab: TabId);
}

/// STUB. Why: loading a real page needs a TCP/IP stack, DNS, TLS 1.3
/// with certificate validation, and HTTP/1.1–2. None of that is part of the
/// browser shell, and fusionOS's networking API isn't known here.
/// This placeholder never reports success: every request fails visibly with
/// `LoadError::Unsupported`, keeping history and navigation testable without
/// pretending that a network stack exists.
#[derive(Default)]
pub struct StubLoader {
    pending: Vec<LoadRequest>,
}

impl StubLoader {
    /// Call once per frame: visibly refuses everything started since last call.
    pub fn pump(&mut self, browser: &mut Browser) {
        for req in core::mem::take(&mut self.pending) {
            browser.load_finished(req.tab, req.seq, Err(LoadError::Unsupported));
        }
    }
}

impl PageLoader for StubLoader {
    fn start(&mut self, req: &LoadRequest) {
        self.pending.push(req.clone());
    }
    fn cancel(&mut self, tab: TabId) {
        self.pending.retain(|r| r.tab != tab);
    }
}

// ---------------------------------------------------------------------------
// Browser: tabs + history + policy + search together
// ---------------------------------------------------------------------------

/// The engine facade the UI talks to.
pub struct Browser {
    pub tabs: TabManager,
    pub search: SearchProvider,
    pub policy: Policy,
    outbox: Vec<LoadRequest>,
    cancels: Vec<TabId>,
}

impl Browser {
    pub fn new(search: SearchProvider, policy: Policy) -> Browser {
        let mut b = Browser {
            tabs: TabManager::new(),
            search,
            policy,
            outbox: Vec::new(),
            cancels: Vec::new(),
        };
        b.new_tab();
        b
    }

    /// Requests produced since the last call; hand them to a [`PageLoader`].
    pub fn take_requests(&mut self) -> Vec<LoadRequest> {
        core::mem::take(&mut self.outbox)
    }
    /// Tabs whose load should be cancelled (closed, stopped, navigated away).
    pub fn take_cancels(&mut self) -> Vec<TabId> {
        core::mem::take(&mut self.cancels)
    }

    /// Forwards pending work straight to a loader.
    pub fn drive(&mut self, loader: &mut dyn PageLoader) {
        for t in self.take_cancels() {
            loader.cancel(t);
        }
        for r in self.take_requests() {
            loader.start(&r);
        }
    }

    pub fn new_tab(&mut self) -> TabId {
        let id = self.tabs.open();
        if let Some(t) = self.tabs.get_mut(id) {
            if t.history.is_empty() {
                t.history.push(Url::new_tab());
                t.state = LoadState::Idle;
            }
        }
        id
    }

    /// Returns true when the last tab was closed (the app should close, as
    /// Suna's browser dialog did).
    pub fn close_tab(&mut self, id: TabId) -> bool {
        self.cancels.push(id);
        self.outbox.retain(|r| r.tab != id);
        self.tabs.close(id)
    }

    /// Text typed in the address bar.
    pub fn navigate_input(&mut self, input: &str) -> Result<OmniboxResult, NavError> {
        let r = resolve_input(input, &self.search).map_err(NavError::BadInput)?;
        match &r {
            OmniboxResult::Address(url) => self.navigate(url.clone())?,
            OmniboxResult::SearchUnavailable => return Err(NavError::SearchUnavailable),
        }
        Ok(r)
    }

    pub fn navigate(&mut self, url: Url) -> Result<(), NavError> {
        self.policy.check(&url)?;
        let tab = self.tabs.active_mut().ok_or(NavError::NoTab)?;
        tab.history.push(url);
        Self::start_load(tab, &mut self.outbox, &mut self.cancels);
        Ok(())
    }

    pub fn back(&mut self) -> Result<(), NavError> {
        let tab = self.tabs.active_mut().ok_or(NavError::NoTab)?;
        tab.history.back().ok_or(NavError::NothingToGoTo)?;
        Self::start_load(tab, &mut self.outbox, &mut self.cancels);
        Ok(())
    }

    pub fn forward(&mut self) -> Result<(), NavError> {
        let tab = self.tabs.active_mut().ok_or(NavError::NoTab)?;
        tab.history.forward().ok_or(NavError::NothingToGoTo)?;
        Self::start_load(tab, &mut self.outbox, &mut self.cancels);
        Ok(())
    }

    pub fn reload(&mut self) -> Result<(), NavError> {
        let tab = self.tabs.active_mut().ok_or(NavError::NoTab)?;
        if tab.url().is_none() {
            return Err(NavError::NothingToGoTo);
        }
        Self::start_load(tab, &mut self.outbox, &mut self.cancels);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(tab) = self.tabs.active_mut() {
            if tab.is_loading() {
                tab.nav_seq = tab.nav_seq.wrapping_add(1);
                tab.state = LoadState::Idle;
                self.cancels.push(tab.id);
            }
        }
    }

    fn start_load(tab: &mut Tab, outbox: &mut Vec<LoadRequest>, cancels: &mut Vec<TabId>) {
        if tab.is_loading() {
            cancels.push(tab.id);
        }
        tab.nav_seq = tab.nav_seq.wrapping_add(1);
        outbox.retain(|r| r.tab != tab.id);
        let url = match tab.url() {
            Some(u) => u.clone(),
            None => return,
        };
        if url.scheme == Scheme::About {
            // Internal pages are never fetched.
            tab.state = LoadState::Done;
            return;
        }
        tab.state = LoadState::Loading { progress: None };
        outbox.push(LoadRequest {
            tab: tab.id,
            seq: tab.nav_seq,
            url,
        });
    }

    pub fn load_progress(&mut self, tab: TabId, seq: u32, permille: u16) {
        if let Some(t) = self.tabs.get_mut(tab) {
            if t.nav_seq == seq && t.is_loading() {
                t.state = LoadState::Loading {
                    progress: Some(permille.min(1000)),
                };
            }
        }
    }

    /// Returns false when the result was stale and ignored.
    pub fn load_finished(
        &mut self,
        tab: TabId,
        seq: u32,
        result: Result<PageInfo, LoadError>,
    ) -> bool {
        let t = match self.tabs.get_mut(tab) {
            Some(t) if t.nav_seq == seq => t,
            _ => return false,
        };
        match result {
            Ok(info) => {
                if let Some(u) = info.final_url {
                    if self.policy.check(&u).is_err() {
                        t.state =
                            LoadState::Failed(LoadError::Other(String::from("redirect refused")));
                        return true;
                    }
                    t.history.replace(u);
                }
                if let (Some(title), Some(e)) = (info.title, t.history.current_mut()) {
                    let title = title.trim();
                    if !title.is_empty() {
                        e.title = title.chars().take(120).collect();
                    }
                }
                t.state = LoadState::Done;
            }
            Err(e) => t.state = LoadState::Failed(e),
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalises() {
        let u = Url::parse("HTTPS://User:pw@Example.COM:443/a/./b/../c?x=1 2#Top").unwrap();
        assert_eq!(u.scheme, Scheme::Https);
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, None);
        assert_eq!(u.path, "/a/c");
        assert_eq!(u.to_string(), "https://example.com/a/c?x=1%202#Top");
        assert_eq!(
            Url::parse("https://good.com@evil.com/").unwrap().host,
            "evil.com"
        );
        assert_eq!(
            Url::parse("https://[::1]:8080/").unwrap().display_host(),
            "[::1]:8080"
        );
        assert_eq!(Url::parse("about:newtab").unwrap(), Url::new_tab());
    }

    #[test]
    fn rejects_bad_urls() {
        assert_eq!(Url::parse(""), Err(UrlError::Empty));
        assert_eq!(Url::parse("https://"), Err(UrlError::MissingHost));
        assert_eq!(
            Url::parse("https://bad_host-.com"),
            Err(UrlError::InvalidHost)
        );
        assert_eq!(
            Url::parse("https://a.com:99999"),
            Err(UrlError::InvalidPort)
        );
        assert_eq!(Url::parse("https://bücher.de"), Err(UrlError::NonAsciiHost));
        assert_eq!(Url::parse("1http://a.com"), Err(UrlError::InvalidScheme));
    }

    #[test]
    fn omnibox_is_https_only_and_search_is_unavailable() {
        let search = SearchProvider;
        assert_eq!(
            resolve_input("example.com/about", &search).unwrap(),
            OmniboxResult::Address(Url::parse("https://example.com/about").unwrap())
        );
        assert!(matches!(
            resolve_input("localhost:8080", &search).unwrap(),
            OmniboxResult::Address(_)
        ));
        for query in ["how does a volcano work", "note: buy milk", "v1.2"] {
            assert_eq!(
                resolve_input(query, &search),
                Ok(OmniboxResult::SearchUnavailable)
            );
        }
        let mut browser = Browser::new(search, Policy::default());
        assert_eq!(
            browser.navigate_input("volcano"),
            Err(NavError::SearchUnavailable)
        );
        assert_eq!(browser.tabs.active().unwrap().url(), Some(&Url::new_tab()));
    }

    #[test]
    fn policy_refuses_http_other_schemes_and_typed_internal_pages() {
        let mut p = Policy::default();
        assert_eq!(
            p.check(&Url::parse("http://a.com").unwrap()),
            Err(NavError::Insecure)
        );
        assert_eq!(
            p.check(&Url::parse("ftp://a.com").unwrap()),
            Err(NavError::UnsupportedScheme)
        );
        assert_eq!(
            p.check(&Url::parse("about:blank").unwrap()),
            Err(NavError::UnsupportedScheme)
        );
        assert_eq!(p.check(&Url::new_tab()), Ok(()));
        p.internal_origins
            .push(String::from("https://fusion.local"));
        assert_eq!(
            p.check(&Url::parse("https://fusion.local/x").unwrap()),
            Err(NavError::InternalOrigin)
        );
        assert!(p.block_popups(&Url::parse("https://example.com/").unwrap()));
    }

    #[test]
    fn history_is_independent_and_bounded() {
        let mut h = History::default();
        let u = |s: &str| Url::parse(s).unwrap();
        h.push(u("https://a.com"));
        h.push(u("https://b.com"));
        h.push(u("https://c.com"));
        assert_eq!(h.back().unwrap().host, "b.com");
        assert_eq!(h.back().unwrap().host, "a.com");
        assert!(h.back().is_none());
        assert_eq!(h.forward().unwrap().host, "b.com");
        h.push(u("https://d.com"));
        assert!(!h.can_forward());
        assert_eq!(h.len(), 3);
        for i in 0..100 {
            h.push(u(&format!("https://x{}.com", i)));
        }
        assert_eq!(h.len(), History::MAX_ENTRIES);
        assert_eq!(h.current().unwrap().url.host, "x99.com");
    }

    #[test]
    fn tabs_are_bounded_and_last_close_is_recoverable() {
        let mut t = TabManager::new();
        let first = t.open();
        for _ in 1..TabManager::MAX_TABS {
            t.open();
        }
        assert_eq!(t.len(), TabManager::MAX_TABS);
        assert_eq!(t.open(), t.active().unwrap().id);
        assert_eq!(t.len(), TabManager::MAX_TABS);
        for id in t.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>() {
            t.close(id);
        }
        assert!(t.is_empty());
        let fresh = t.open();
        assert_ne!(fresh, first);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn navigation_flow_never_fakes_a_successful_load() {
        let mut b = Browser::new(SearchProvider, Policy::default());
        let mut loader = StubLoader::default();
        b.navigate_input("example.com").unwrap();
        assert!(b.tabs.active().unwrap().is_loading());
        let stale = b.take_requests();
        b.navigate_input("rust-lang.org").unwrap();
        assert!(!b.load_finished(stale[0].tab, stale[0].seq, Ok(PageInfo::default())));
        b.drive(&mut loader);
        loader.pump(&mut b);
        assert_eq!(
            b.tabs.active().unwrap().state,
            LoadState::Failed(LoadError::Unsupported)
        );
        assert_eq!(b.tabs.active().unwrap().title(), "rust-lang.org");
        b.back().unwrap();
        assert_eq!(b.tabs.active().unwrap().url().unwrap().host, "example.com");
        b.back().unwrap();
        assert!(b.tabs.active().unwrap().url().unwrap().is_new_tab());
        assert_eq!(b.back(), Err(NavError::NothingToGoTo));
        assert_eq!(b.navigate_input("http://a.com"), Err(NavError::Insecure));
    }
}
