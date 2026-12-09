//! Linear framebuffer console (Multiboot2 tag 8), with an 8x16 text mode
//! rendered from the hand-encoded 8x8 font (each font row drawn twice).
//!
//! Fallback chain for kernel logging (see log.rs): the VGA text buffer is
//! always written, the framebuffer console is added when GRUB gave us a
//! 32-bpp RGB framebuffer, and the serial port always gets a copy. If the
//! firmware/bootloader left us in text mode, nothing here activates and VGA
//! carries the boot output alone.
//!
//! The pixel writer honors the tag's RGB field positions/sizes instead of
//! assuming XRGB8888 — cheap insurance for firmware with BGR layouts.

use crate::font8x8::FONT8X8;
use crate::memory;
use crate::multiboot::{FramebufferInfo, MultibootInfo};
use crate::spinlock::IrqSpinLock;
use crate::ui::surface::SurfaceMut;
use core::fmt;
use core::fmt::Write as _; // write_fmt() is a trait method — must be in scope
use core::sync::atomic::{AtomicBool, Ordering};

const CHAR_W: usize = 8;
const CHAR_H: usize = 16; // 8x8 font, rows doubled vertically
const FIRST_GLYPH: u8 = 0x20;
const LAST_GLYPH: u8 = 0x7E;

struct FbConsole {
    /// Virtual base of the mapped framebuffer (MMIO window, cacheable).
    va: usize,
    pitch: usize,      // bytes per scanline
    width_px: usize,
    height_px: usize,
    cols: usize,
    rows: usize,
    cursor_x: usize,   // in character cells
    cursor_y: usize,
    fg: u32,           // composed device-format pixel values
    bg: u32,
    /// The pixel layout is exactly XRGB8888 (R@16, G@8, B@0) — the one
    /// layout the compositor's 0x00RRGGBB palette blits without a
    /// conversion pass (6.11 hand-off gate; QEMU's std VGA provides it).
    xrgb8888: bool,
}

impl FbConsole {
    fn new(va: usize, info: &FramebufferInfo) -> Self {
        let compose = |r: u8, g: u8, b: u8| compose_pixel(info, r, g, b);
        FbConsole {
            va,
            pitch: info.pitch as usize,
            width_px: info.width as usize,
            height_px: info.height as usize,
            cols: info.width as usize / CHAR_W,
            rows: info.height as usize / CHAR_H,
            cursor_x: 0,
            cursor_y: 0,
            fg: compose(0xFF, 0xFF, 0xFF), // white text
            bg: compose(0x00, 0x00, 0x00), // on black
            xrgb8888: info.red_pos == 16
                && info.red_size == 8
                && info.green_pos == 8
                && info.green_size == 8
                && info.blue_pos == 0
                && info.blue_size == 8,
        }
    }

    fn put_pixel(&mut self, x: usize, y: usize, color: u32) {
        if x >= self.width_px || y >= self.height_px {
            return;
        }
        // SAFETY: (x, y) is bounds-checked above; the framebuffer is mapped
        // cacheable WB, so plain volatile writes are the right tool.
        unsafe {
            ((self.va + y * self.pitch + x * 4) as *mut u32).write_volatile(color);
        }
    }

    /// Read a pixel back — used by the self-tests to verify rendering
    /// against the font table.
    pub fn read_pixel(&self, x: usize, y: usize) -> Option<u32> {
        if x >= self.width_px || y >= self.height_px {
            return None;
        }
        // SAFETY: bounds-checked MMIO read of the mapped framebuffer.
        Some(unsafe { ((self.va + y * self.pitch + x * 4) as *const u32).read_volatile() })
    }

    fn draw_glyph(&mut self, col: usize, row: usize, c: u8) {
        let glyph = if (FIRST_GLYPH..=LAST_GLYPH).contains(&c) {
            &FONT8X8[(c - FIRST_GLYPH) as usize]
        } else {
            &FONT8X8[(b'?' - FIRST_GLYPH) as usize]
        };
        let px = col * CHAR_W;
        let py = row * CHAR_H;
        for y in 0..CHAR_H {
            // Vertical doubling: font row y/2 covers two scanlines.
            let bits = glyph[y / 2];
            for x in 0..CHAR_W {
                let on = bits & (0x80 >> x) != 0;
                self.put_pixel(px + x, py + y, if on { self.fg } else { self.bg });
            }
        }
    }

    fn clear(&mut self) {
        if self.bg == 0 {
            // SAFETY: the whole mapped region is ours; bg pixel 0 == zeroed
            // bytes for every sane RGB layout.
            unsafe {
                core::ptr::write_bytes(self.va as *mut u8, 0, self.height_px * self.pitch);
            }
        } else {
            for y in 0..self.height_px {
                for x in 0..self.width_px {
                    self.put_pixel(x, y, self.bg);
                }
            }
        }
        self.cursor_x = 0;
        self.cursor_y = 0;
    }

    /// Scroll up by one text row: memmove the framebuffer down over itself,
    /// then blank the freed bottom row.
    fn scroll(&mut self) {
        let bytes_per_row = CHAR_H * self.pitch;
        let total = self.height_px * self.pitch;
        // SAFETY: src/dst are inside the same mapped region and overlap
        // upward — ptr::copy is the memmove variant and handles that.
        unsafe {
            core::ptr::copy(
                (self.va + bytes_per_row) as *const u8,
                self.va as *mut u8,
                total - bytes_per_row,
            );
        }
        for y in (self.height_px - CHAR_H)..self.height_px {
            for x in 0..self.width_px {
                self.put_pixel(x, y, self.bg);
            }
        }
    }

    fn write_byte(&mut self, byte: u8) {
        if byte == b'\n' {
            self.cursor_x = 0;
            self.cursor_y += 1;
        } else {
            self.draw_glyph(self.cursor_x, self.cursor_y, byte);
            self.cursor_x += 1;
            if self.cursor_x >= self.cols {
                self.cursor_x = 0;
                self.cursor_y += 1;
            }
        }
        if self.cursor_y >= self.rows {
            self.scroll();
            self.cursor_y = self.rows - 1;
        }
    }

    fn write_string(&mut self, s: &str) {
        for b in s.bytes() {
            self.write_byte(b);
        }
    }
}

/// Compose a device-format pixel from 8-bit RGB channels, honoring the
/// tag's field positions/sizes (fields smaller than 8 bits take the top
/// bits of the channel).
fn compose_pixel(info: &FramebufferInfo, r: u8, g: u8, b: u8) -> u32 {
    fn field(value: u8, pos: u8, size: u8) -> u32 {
        if size == 0 || size > 32 {
            return 0;
        }
        let scaled = if size >= 8 {
            (value as u32) << (size - 8)
        } else {
            (value as u32) >> (8 - size)
        };
        let mask = if size >= 32 { u32::MAX } else { (1u32 << size) - 1 };
        (scaled & mask) << pos
    }
    field(r, info.red_pos, info.red_size)
        | field(g, info.green_pos, info.green_size)
        | field(b, info.blue_pos, info.blue_size)
}

impl fmt::Write for FbConsole {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_string(s);
        Ok(())
    }
}

static CONSOLE: IrqSpinLock<Option<FbConsole>> = IrqSpinLock::new(None);
static INITIALIZED: AtomicBool = AtomicBool::new(false);
/// 6.11: the compositor owns the screen. The text console stops writing
/// pixels the moment this flips (the log chain keeps VGA + serial, so
/// `println!` output is never lost — it just leaves the graphical screen).
static COMPOSITOR_OWNS: AtomicBool = AtomicBool::new(false);

/// Hand the framebuffer to the UI substrate (6.11): silence the console
/// and report the pixel geometry the compositor should initialize with.
/// None when there is no 32-bpp framebuffer at all (VGA boots — the
/// degraded mode, console stays) or when the pixel layout is not
/// XRGB8888 (the compositor's palette is 0x00RRGGBB; blitting through a
/// swizzle it doesn't know would draw lies, so the honest answer is to
/// keep the text console — logged).
pub fn take_for_compositor() -> Option<(u32, u32)> {
    let (xrgb8888, dims) = {
        let guard = CONSOLE.lock();
        let console = guard.as_ref()?;
        (
            console.xrgb8888,
            (console.width_px as u32, console.height_px as u32),
        )
        // Guard drops HERE — the warn below prints through _print, which
        // takes this same lock; printing under the guard would self-deadlock.
    };
    if !xrgb8888 {
        crate::println!("[warn] framebuffer: non-XRGB8888 layout — UI hand-off refused, console stays");
        return None;
    }
    COMPOSITOR_OWNS.store(true, Ordering::Relaxed);
    Some(dims)
}

/// A fresh SurfaceMut over the real framebuffer for one compositor
/// present (6.11). Rebuilt per call: the view borrows MMIO, and handing
/// out a fresh borrow per present keeps the aliasing story trivial —
/// the compositor is the ONLY writer after take_for_compositor (the
/// console is silenced by COMPOSITOR_OWNS). None while the compositor
/// does not own the screen: the frame loop simply skips presenting and
/// the text console carries the boot (degraded mode).
pub fn compositor_target() -> Option<SurfaceMut<'static>> {
    if !COMPOSITOR_OWNS.load(Ordering::Relaxed) {
        return None;
    }
    let guard = CONSOLE.lock();
    let c = guard.as_ref()?;
    let (w, h, stride) = (c.width_px as u32, c.height_px as u32, (c.pitch / 4) as u32);
    let (va, len) = (c.va, c.height_px * (c.pitch / 4));
    drop(guard);
    // SAFETY: [va, va + h*pitch) is the mapped, writable framebuffer
    // (32 bpp, so pitch/4 u32s per scanline); the compositor exclusively
    // owns it per the contract above. The mapping outlives the kernel.
    let buf = unsafe { core::slice::from_raw_parts_mut(va as *mut u32, len) };
    SurfaceMut::new(w, h, stride, buf)
}

/// Leave ordinary framebuffer selection entirely to GRUB.
#[cfg(not(fusionos_phone))]
fn select_mode(info: FramebufferInfo) -> FramebufferInfo {
    info
}

/// Select the exact phone panel through QEMU's Bochs display interface.
///
/// SeaBIOS exposes only its compiled-in VBE mode list to GRUB, so a tall
/// 1080x2340 request falls back to a smaller listed mode. The underlying
/// BGA registers support the panel directly. This phone-only path programs
/// the mode after GRUB hands over, then derives the metadata from readback;
/// an unsupported or clipped mode is a boot failure, never a fallback.
#[cfg(fusionos_phone)]
fn select_mode(mut info: FramebufferInfo) -> FramebufferInfo {
    use crate::arch::x86_64::io::{inw, outw};

    const INDEX: u16 = 0x01CE;
    const DATA: u16 = 0x01CF;
    const ID: u16 = 0;
    const XRES: u16 = 1;
    const YRES: u16 = 2;
    const BPP: u16 = 3;
    const ENABLE: u16 = 4;
    const BANK: u16 = 5;
    const VIRT_WIDTH: u16 = 6;
    const VIRT_HEIGHT: u16 = 7;
    const X_OFFSET: u16 = 8;
    const Y_OFFSET: u16 = 9;
    const WIDTH: u16 = 1080;
    const HEIGHT: u16 = 2340;

    fn read(register: u16) -> u16 {
        // SAFETY: select_mode is compiled only for the QEMU phone target,
        // whose standard VGA device owns the BGA ports at 0x1CE/0x1CF.
        unsafe {
            outw(INDEX, register);
            inw(DATA)
        }
    }

    fn write(register: u16, value: u16) {
        // SAFETY: same device/port contract as read above.
        unsafe {
            outw(INDEX, register);
            outw(DATA, value);
        }
    }

    let id = read(ID);
    assert!((0xB0C0..=0xB0C5).contains(&id), "phone BGA unavailable: id={:#x}", id);

    write(ENABLE, 0);
    write(XRES, WIDTH);
    write(YRES, HEIGHT);
    write(BPP, 32);
    write(BANK, 0);
    write(VIRT_WIDTH, WIDTH);
    write(VIRT_HEIGHT, HEIGHT);
    write(X_OFFSET, 0);
    write(Y_OFFSET, 0);
    // ENABLED | LFB_ENABLED: start at a cleared, linear 32-bpp framebuffer.
    write(ENABLE, 0x01 | 0x40);

    let actual = (read(XRES), read(YRES), read(BPP), read(VIRT_WIDTH));
    assert_eq!(actual, (WIDTH, HEIGHT, 32, WIDTH), "phone BGA mode readback mismatch");
    assert_eq!((read(X_OFFSET), read(Y_OFFSET)), (0, 0));

    info.width = actual.0 as u32;
    info.height = actual.1 as u32;
    info.bpp = actual.2 as u8;
    info.pitch = actual.3 as u32 * 4;
    // BGA's 32-bpp linear mode is little-endian XRGB8888.
    info.red_pos = 16;
    info.red_size = 8;
    info.green_pos = 8;
    info.green_size = 8;
    info.blue_pos = 0;
    info.blue_size = 8;
    info
}

/// Activate the framebuffer console if GRUB supplied a usable mode.
/// Returns true when the console is live. Called after memory + heap init
/// (needs map_mmio); VGA and serial are already running by then.
pub fn init(mbi: &MultibootInfo) -> bool {
    let Some(info) = mbi.framebuffer() else {
        return false;
    };
    // We only implement 32-bpp direct RGB. 24/16/8-bpp modes are parsed but
    // rejected here — VGA text mode remains the fallback console.
    if info.bpp != 32 {
        return false;
    }
    let info = select_mode(info);
    let size = info.pitch as usize * info.height as usize;
    // Cacheable: VRAM accepts write-back caching and the console is far too
    // slow without it. (Write-combining would be faster still but needs the
    // PAT — deferred.)
    let va = memory::map_mmio(info.address, size, true);
    let mut console = FbConsole::new(va as usize, &info);
    console.clear();
    crate::println!(
        "[info] framebuffer: {}x{}x{} at {:#x}, pitch {}",
        info.width, info.height, info.bpp, info.address, info.pitch
    );

    *CONSOLE.lock() = Some(console);
    INITIALIZED.store(true, Ordering::Relaxed);
    true
}

pub fn is_available() -> bool {
    INITIALIZED.load(Ordering::Relaxed)
}

/// Console size in character cells: (cols, rows).
pub fn dimensions() -> Option<(usize, usize)> {
    CONSOLE.lock().as_ref().map(|c| (c.cols, c.rows))
}

/// Active panel size after hardware mode selection and readback. Unlike the
/// Multiboot2 tag, this cannot contain GRUB's superseded fallback geometry.
pub fn pixel_dimensions() -> Option<(u32, u32)> {
    CONSOLE
        .lock()
        .as_ref()
        .map(|c| (c.width_px as u32, c.height_px as u32))
}

/// Read back a pixel, for the render self-tests.
pub fn read_pixel(x: usize, y: usize) -> Option<u32> {
    CONSOLE.lock().as_ref().and_then(|c| c.read_pixel(x, y))
}

/// Draw a glyph at an absolute cell without touching the cursor — test
/// support (and the future panic-screen renderer).
pub fn draw_at(col: usize, row: usize, ch: u8) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        if col < console.cols && row < console.rows {
            console.draw_glyph(col, row, ch);
        }
    }
}

/// Force exactly one scroll — test support for the scroll logic.
pub fn test_scroll_once() {
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.scroll();
    }
}

/// Called by the print macros (log.rs) as the third link of the output
/// chain. Never invoked from IRQ context per the handler rules, so taking
/// the console lock here cannot deadlock an interrupt handler. Silent
/// once the compositor owns the screen (6.11) — VGA + serial keep the
/// log alive from then on.
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    if !INITIALIZED.load(Ordering::Relaxed) || COMPOSITOR_OWNS.load(Ordering::Relaxed) {
        return;
    }
    if let Some(console) = CONSOLE.lock().as_mut() {
        let _ = console.write_fmt(args);
    }
}
