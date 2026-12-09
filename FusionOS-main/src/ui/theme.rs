//! Semantic color tokens (design doc §2): app-facing code NEVER sees a hex
//! literal — it asks for a TOKEN and gets a color for the CURRENT theme and
//! accent. Two themes (dark default, light) switchable at runtime via the
//! settings store; three accent hues (coral default, blue, green).
//!
//! Colors are 0x00RRGGBB here; the compositor converts to the framebuffer's
//! device format once per blit, so tokens stay device-agnostic.
//!
//! Dark body text is restricted to #FFFFFF and #E0E0E0. The shared text
//! renderer also checks every visible glyph pixel against its actual background
//! and selects a black/white fallback if a semantic pairing would miss WCAG
//! AA. Prompt fades reveal fully checked pixels rather than blending through
//! low-contrast intermediates. This covers accent text on light surfaces and
//! text over native-app artwork without maintaining a fragile call-site list.

/// The two runtime themes. Dark is the default (§2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    Dark,
    Light,
}

/// The one accent hue (§2), in three variants.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accent {
    Coral,
    Blue,
    Green,
}

/// Every semantic token. Adding a token here is a substrate change; apps
/// must never invent their own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Token {
    Bg,
    BgElevated,
    Surface,
    SurfaceRaised,
    TextPrimary,
    TextSecondary,
    TextTertiary,
    Accent,
    AccentContrast,
    Border,
    Error,
    Warning,
    Success,
    Info,
    /// Low-alpha elevation shadow; applications resolve it like every other
    /// semantic color instead of embedding a theme-incompatible hex literal.
    Shadow,
}

/// All tokens, including colors that native apps may use as artwork behind
/// text. The contrast acceptance sweep crosses this with every text token.
pub const ALL: [Token; 15] = [
    Token::Bg,
    Token::BgElevated,
    Token::Surface,
    Token::SurfaceRaised,
    Token::TextPrimary,
    Token::TextSecondary,
    Token::TextTertiary,
    Token::Accent,
    Token::AccentContrast,
    Token::Border,
    Token::Error,
    Token::Warning,
    Token::Success,
    Token::Info,
    Token::Shadow,
];

/// FusionOS palette in the framebuffer's device format 0xAARRGGBB.
/// These are the ONLY colour literals app-facing code may use; the `Token`
/// table above stays 0x00RRGGBB for the legacy theme API.
pub const OPAQUE: u32 = 0xFF00_0000;
pub const BG_SYSTEM: u32 = 0xFF00_0000;
pub const BG_GROUPED_CELL: u32 = 0xFF1C_1C1E;
pub const BG_TERTIARY: u32 = 0xFF2C_2C2E;
pub const FILL_SEARCH: u32 = 0xFF18_1818;
pub const TEXT_PRIMARY: u32 = 0xFFFF_FFFF;
pub const TEXT_SECONDARY: u32 = 0x99EB_EBF5;
pub const TEXT_TERTIARY: u32 = 0x4DEB_EBF5;
pub const SEPARATOR: u32 = 0xA654_5458;
pub const ACCENT: u32 = 0xFFFF_6B5A;
pub const SYSTEM_RED: u32 = 0xFFFF_453A;
pub const SYSTEM_GREEN: u32 = 0xFF30_D158;
pub const GLASS_TINT: u32 = 0x1FFF_FFFF;
pub const GLASS_SELECTION: u32 = 0x7300_0000;
pub const DIM_SCRIM: u32 = 0x3300_0000;
pub const GLASS_BASE: u32 = 0x25FF_FFFF;
pub const GLASS_EDGE: u32 = 0x90FF_FFFF;
pub const GLASS_SHADOW: u32 = 0x4000_0000;
pub const GLASS_AMBIENT: u32 = 0x15DD_EEFF;

/// The 0x00RRGGBB view of a device colour, for the legacy token API.
pub const fn rgb(argb: u32) -> u32 {
    argb & 0x00FF_FFFF
}

/// Neutrals and semantic states per theme (the accent pair is separate —
/// it depends on the accent setting, not just the theme).
const fn neutral(theme: Theme, token: Token) -> u32 {
    match theme {
        Theme::Dark => match token {
            // Deep blue/gray rather than flat black. The elevation tokens
            // stay neutral enough for existing apps while sharing the hue.
            Token::Bg => 0x0010_1218,
            Token::BgElevated => 0x0013_1C29,
            Token::Surface => 0x001E_1E24,
            Token::SurfaceRaised => 0x0026_262E,
            Token::TextPrimary => 0x00FF_FFFF,
            Token::TextSecondary | Token::TextTertiary => 0x00E0_E0E0,
            Token::Border => 0x0035_353F,
            Token::Error => 0x00FF_5A52,
            Token::Warning => 0x00FF_B224,
            Token::Success => 0x0034_C77B,
            Token::Info => 0x004F_A3FF,
            Token::Shadow => 0x0004_070C,
            // Filled by accent_color(); unreachable through color().
            Token::Accent | Token::AccentContrast => 0,
        },
        Theme::Light => match token {
            Token::Bg => 0x00F5_F5F7,
            Token::BgElevated => 0x00FF_FFFF,
            Token::Surface => 0x00FA_FAFC,
            Token::SurfaceRaised => 0x00FF_FFFF,
            Token::TextPrimary => 0x001B_1B1F,
            Token::TextSecondary | Token::TextTertiary => 0x0055_555E,
            Token::Border => 0x00D9_D9E0,
            // Same hues, deepened for AA on light surfaces.
            Token::Error => 0x00D9_342E,
            Token::Warning => 0x00B5_7A00,
            Token::Success => 0x001E_8F56,
            Token::Info => 0x001F_6FD6,
            Token::Shadow => 0x0020_2733,
            Token::Accent | Token::AccentContrast => 0,
        },
    }
}

/// The accent pair: the hue itself, plus the color of content placed ON the
/// hue (near-black on coral/green, white on blue — whichever holds AA).
const fn accent_color(accent: Accent, token: Token) -> u32 {
    match accent {
        Accent::Coral => match token {
            Token::Accent => 0x00FF_7A66,
            Token::AccentContrast => 0x001A_0E0B,
            _ => 0,
        },
        Accent::Blue => match token {
            Token::Accent => 0x002F_7BFF,
            Token::AccentContrast => 0x00FF_FFFF,
            _ => 0,
        },
        Accent::Green => match token {
            Token::Accent => 0x001F_A97A,
            Token::AccentContrast => 0x000A_1410,
            _ => 0,
        },
    }
}

/// Resolve a token to 0x00RRGGBB for the given theme and accent. This is the
/// ONLY color lookup app-facing code may use.
pub const fn color(theme: Theme, accent: Accent, token: Token) -> u32 {
    match token {
        Token::Accent | Token::AccentContrast => accent_color(accent, token),
        _ => neutral(theme, token),
    }
}

/// WCAG sRGB linear channel values multiplied by 1,000,000 and rounded to the
/// nearest integer. A table keeps per-pixel contrast checks allocation-free,
/// deterministic, and free of floating-point/SSE state in kernel tasks.
#[rustfmt::skip]
const SRGB_LINEAR: [u32; 256] = [
    0, 304, 607, 911, 1214, 1518, 1821, 2125,
    2428, 2732, 3035, 3347, 3677, 4025, 4391, 4777,
    5182, 5605, 6049, 6512, 6995, 7499, 8023, 8568,
    9134, 9721, 10330, 10960, 11612, 12286, 12983, 13702,
    14444, 15209, 15996, 16807, 17642, 18500, 19382, 20289,
    21219, 22174, 23153, 24158, 25187, 26241, 27321, 28426,
    29557, 30713, 31896, 33105, 34340, 35601, 36889, 38204,
    39546, 40915, 42311, 43735, 45186, 46665, 48172, 49707,
    51269, 52861, 54480, 56128, 57805, 59511, 61246, 63010,
    64803, 66626, 68478, 70360, 72272, 74214, 76185, 78187,
    80220, 82283, 84376, 86500, 88656, 90842, 93059, 95307,
    97587, 99899, 102242, 104616, 107023, 109462, 111932, 114435,
    116971, 119538, 122139, 124772, 127438, 130136, 132868, 135633,
    138432, 141263, 144128, 147027, 149960, 152926, 155926, 158961,
    162029, 165132, 168269, 171441, 174647, 177888, 181164, 184475,
    187821, 191202, 194618, 198069, 201556, 205079, 208637, 212231,
    215861, 219526, 223228, 226966, 230740, 234551, 238398, 242281,
    246201, 250158, 254152, 258183, 262251, 266356, 270498, 274677,
    278894, 283149, 287441, 291771, 296138, 300544, 304987, 309469,
    313989, 318547, 323143, 327778, 332452, 337164, 341914, 346704,
    351533, 356400, 361307, 366253, 371238, 376262, 381326, 386429,
    391572, 396755, 401978, 407240, 412543, 417885, 423268, 428690,
    434154, 439657, 445201, 450786, 456411, 462077, 467784, 473531,
    479320, 485150, 491021, 496933, 502886, 508881, 514918, 520996,
    527115, 533276, 539479, 545724, 552011, 558340, 564712, 571125,
    577580, 584078, 590619, 597202, 603827, 610496, 617207, 623960,
    630757, 637597, 644480, 651406, 658375, 665387, 672443, 679542,
    686685, 693872, 701102, 708376, 715694, 723055, 730461, 737910,
    745404, 752942, 760525, 768151, 775822, 783538, 791298, 799103,
    806952, 814847, 822786, 830770, 838799, 846873, 854993, 863157,
    871367, 879622, 887923, 896269, 904661, 913099, 921582, 930111,
    938686, 947307, 955973, 964686, 973445, 982251, 991102, 1000000,
];

/// WCAG relative luminance, scaled by 1,000,000.
pub const fn luminance(color: u32) -> u32 {
    let r = SRGB_LINEAR[((color >> 16) & 0xff) as usize];
    let g = SRGB_LINEAR[((color >> 8) & 0xff) as usize];
    let b = SRGB_LINEAR[(color & 0xff) as usize];
    ((2_126 * r as u64 + 7_152 * g as u64 + 722 * b as u64) / 10_000) as u32
}

/// WCAG contrast ratio multiplied by 1,000 (4.5:1 is therefore 4,500).
pub const fn contrast_ratio_milli(foreground: u32, background: u32) -> u32 {
    let a = luminance(foreground);
    let b = luminance(background);
    let (high, low) = if a >= b { (a, b) } else { (b, a) };
    (high + 50_000) * 1_000 / (low + 50_000)
}

/// Preserve the requested semantic color when it passes AA. Otherwise select
/// whichever of black or white has greater contrast with the actual backdrop.
pub const fn accessible_text(foreground: u32, background: u32) -> u32 {
    if contrast_ratio_milli(foreground, background) >= 4_500 {
        return foreground;
    }
    let white = contrast_ratio_milli(0x00FF_FFFF, background);
    let black = contrast_ratio_milli(0, background);
    if white >= black { 0x00FF_FFFF } else { 0 }
}

/// Raw discriminant -> Token (the SYS_UI_TOKEN ABI's decode step).
/// Unknown values are None, never a panic (§9).
pub fn token_from_raw(raw: u64) -> Option<Token> {
    Some(match raw {
        0 => Token::Bg,
        1 => Token::BgElevated,
        2 => Token::Surface,
        3 => Token::SurfaceRaised,
        4 => Token::TextPrimary,
        5 => Token::TextSecondary,
        6 => Token::TextTertiary,
        7 => Token::Accent,
        8 => Token::AccentContrast,
        9 => Token::Border,
        10 => Token::Error,
        11 => Token::Warning,
        12 => Token::Success,
        13 => Token::Info,
        14 => Token::Shadow,
        _ => return None,
    })
}