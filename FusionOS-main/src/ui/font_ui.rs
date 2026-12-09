//! UI font family (design doc §2, Part 6.2): eight type stops
//! (11/12/14/16/17/20/28/40 px), two weights (regular + medium, NO bold — §2).
//!
//! Phase 2 typography assigns three product roles: greeting/display 28 px,
//! body/buttons 17 px, and tab labels 11 px. The older stops remain available
//! for ABI compatibility and tests, but new product text uses the role
//! constants below instead of selecting an arbitrary numeric size.
//!
//! Where the glyphs come from — a deliberate, documented deviation from
//! §2's "two families (humanist sans + monospace)": a credible humanist
//! sans cannot be hand-encoded in bitmap form, and a BDF/PSF/TTF pipeline
//! is a whole subsystem we do not want on the render path. So v1 derives
//! every stop at COMPILE TIME from the one audited master we already trust
//! — the console's 8x8 set (font8x8.rs, 768 bytes, human-auditable) —
//! doubled to an 8x16 master (exactly what the fb console already does
//! visually) and nearest-neighbor scaled. Consequences, honestly owned:
//! UI and terminal share one monospace bitmap family in v1 (consistency
//! the design doc's pairing wanted anyway), and a real sans remains a
//! Part 6.x candidate behind this exact same API (FontSize / Weight /
//! glyph_row) so no call site changes when it lands.
//!
//! Zero runtime cost: all eight sizes are `static` tables produced by const
//! fns; weight "medium" is a render-time 1 px right-dilate, so there are
//! no extra tables. Bit convention per row: bit 31 = leftmost pixel,
//! independent of the stop's width, so one renderer serves all sizes.

use crate::font8x8::FONT8X8;

/// Printable ASCII minus DEL: 0x20..=0x7E.
pub const GLYPHS: usize = 95;

/// Stable native-canvas classes. Classes 0..=5 retain their original meaning;
/// 6 and 7 are additive, so the 104-byte ring-3 record and old apps are valid.
pub const RAW_DISPLAY: u8 = 4;
pub const RAW_BODY: u8 = 6;
pub const RAW_TAB_LABEL: u8 = 7;

/// The eight type stops. Numeric raw ABI values are defined only by from_raw,
/// never by enum discriminants.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FontSize {
    S11,
    S12,
    S14,
    S16,
    S17,
    S20,
    S28,
    S40,
}

/// Regular + medium only. No bold (§2); medium is the emphasis weight.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Weight {
    Regular,
    Medium,
}

/// Product typography roles. Keeping these here lets tests inspect the same
/// values consumed by home, shell controls, and native canvas producers.
pub const DISPLAY: FontSize = FontSize::S28;
pub const BODY: FontSize = FontSize::S17;
pub const BUTTON: FontSize = FontSize::S17;
pub const TAB_LABEL: FontSize = FontSize::S11;

impl FontSize {
    pub const ALL: [FontSize; 8] = [
        FontSize::S11,
        FontSize::S12,
        FontSize::S14,
        FontSize::S16,
        FontSize::S17,
        FontSize::S20,
        FontSize::S28,
        FontSize::S40,
    ];

    /// Em height in px — the stop's name.
    pub const fn height(self) -> u32 {
        match self {
            FontSize::S11 => 11,
            FontSize::S12 => 12,
            FontSize::S14 => 14,
            FontSize::S16 => 16,
            FontSize::S17 => 17,
            FontSize::S20 => 20,
            FontSize::S28 => 28,
            FontSize::S40 => 40,
        }
    }

    /// Glyph width: half the height (the master's 8x16 aspect is preserved
    /// at every stop, so scaling never distorts letterforms).
    pub const fn width(self) -> u32 {
        self.height() / 2
    }

    /// Monospace advance: width + 1 px tracking. Bitmap grids cannot kern
    /// (§3's "kerning" craft is a Part 6.x item with the real sans); a
    /// uniform 1 px gap is the honest bitmap answer.
    pub const fn advance(self) -> u32 {
        self.width() + 1
    }

    /// Line height (§2): 1.4x for body stops, 1.2x for headings.
    pub const fn line_height(self) -> u32 {
        match self {
            FontSize::S11 | FontSize::S12 | FontSize::S14 | FontSize::S16 | FontSize::S17 => {
                self.height() * 14 / 10
            }
            FontSize::S20 | FontSize::S28 | FontSize::S40 => self.height() * 12 / 10,
        }
    }

    /// Is this a body (1.4x) or heading (1.2x) stop?
    pub const fn is_heading(self) -> bool {
        matches!(self, FontSize::S20 | FontSize::S28 | FontSize::S40)
    }

    /// Raw size class (the SYS_UI_DRAW_TEXT ABI's arg2) -> FontSize.
    /// Unknown classes are None, never a panic (§9) — same discipline as
    /// theme::token_from_raw. Existing values 0..=5 are intentionally frozen.
    pub fn from_raw(raw: u64) -> Option<FontSize> {
        Some(match raw {
            0 => FontSize::S12,
            1 => FontSize::S14,
            2 => FontSize::S16,
            3 => FontSize::S20,
            4 => FontSize::S28,
            5 => FontSize::S40,
            6 => FontSize::S17,
            7 => FontSize::S11,
            _ => return None,
        })
    }
}

/// One row of the 8x16 master: the console glyph's rows doubled
/// vertically, MSB-anchored into a u32 (bit 31 = leftmost pixel).
const fn master_row(g: usize, r: usize) -> u32 {
    (FONT8X8[g][r / 2] as u32) << 24
}

/// Compile-time nearest-neighbor scale of the 8x16 master to H px tall
/// (H/2 wide). Const-evaluated once per stop; the kernel image carries
/// only the resulting tables.
const fn build_size<const H: usize>() -> [[u32; H]; GLYPHS] {
    let mut out = [[0u32; H]; GLYPHS];
    let w = H / 2;
    let mut g = 0;
    while g < GLYPHS {
        let mut y = 0;
        while y < H {
            let sy = y * 16 / H; // source row in 0..16
            let mut row = 0u32;
            let mut x = 0;
            while x < w {
                let sx = x * 16 / H; // == x*8/w: source column in 0..8
                if (master_row(g, sy) >> (31 - sx)) & 1 == 1 {
                    row |= 1 << (31 - x);
                }
                x += 1;
            }
            out[g][y] = row;
            y += 1;
        }
        g += 1;
    }
    out
}

static F11: [[u32; 11]; GLYPHS] = build_size::<11>();
static F12: [[u32; 12]; GLYPHS] = build_size::<12>();
static F14: [[u32; 14]; GLYPHS] = build_size::<14>();
static F16: [[u32; 16]; GLYPHS] = build_size::<16>();
static F17: [[u32; 17]; GLYPHS] = build_size::<17>();
static F20: [[u32; 20]; GLYPHS] = build_size::<20>();
static F28: [[u32; 28]; GLYPHS] = build_size::<28>();
static F40: [[u32; 40]; GLYPHS] = build_size::<40>();

/// Row `y` of glyph `g` (index = byte - 0x20) at the regular weight.
/// Bit 31 = leftmost pixel.
pub fn glyph_row(size: FontSize, g: usize, y: usize) -> u32 {
    match size {
        FontSize::S11 => F11[g][y],
        FontSize::S12 => F12[g][y],
        FontSize::S14 => F14[g][y],
        FontSize::S16 => F16[g][y],
        FontSize::S17 => F17[g][y],
        FontSize::S20 => F20[g][y],
        FontSize::S28 => F28[g][y],
        FontSize::S40 => F40[g][y],
    }
}

/// Row `y` of glyph `g` at the requested weight. Medium = 1 px
/// right-dilate (row | row>>1): it may set the pixel at x == width, which
/// is exactly the 1 px tracking gap the advance reserves — so medium can
/// never bleed into the next glyph, just fill its own gap.
pub fn glyph_row_weighted(size: FontSize, g: usize, y: usize, weight: Weight) -> u32 {
    let row = glyph_row(size, g, y);
    match weight {
        Weight::Regular => row,
        Weight::Medium => row | (row >> 1),
    }
}

/// Map a byte to a glyph index; anything outside printable ASCII renders
/// as '?' — visible substitution beats silent drops when a string
/// contains an unexpected byte (§9: no user input may corrupt rendering).
pub fn glyph_index(b: u8) -> usize {
    if (0x20..=0x7e).contains(&b) {
        (b - 0x20) as usize
    } else {
        (b'?' - 0x20) as usize
    }
}
