//! FusionOS color tokens.
//!
//! The dark palette is stored in framebuffer format 0xAARRGGBB. Translucent
//! source colors are pre-composited over black, so every palette token is an
//! opaque device color. Renderers must use these tokens instead of color
//! literals.
//!
//! The glass tokens are premultiplied source colors. When they are placed over
//! existing pixels, renderers use the corresponding alpha below and perform
//! premultiplied blending, preserving the content behind the glass.

/// The two runtime themes. Dark is the default.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    Dark,
    Light,
}

/// The accent hue variants retained for the legacy token API.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accent {
    Coral,
    Blue,
    Green,
}

/// Every legacy semantic token. Adding a token here is a substrate change;
/// apps must never invent their own.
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

/// All legacy tokens, including colors that native apps may use as artwork
/// behind text. The contrast acceptance sweep crosses this with every text
/// token.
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

// FusionOS dark palette in framebuffer format 0xAARRGGBB.
pub const BG_SYSTEM: u32 = 0xFF_000000;
pub const BG_GROUPED_CELL: u32 = 0xFF_1C1C1E;
pub const BG_TERTIARY: u32 = 0xFF_2C2C2E;
pub const FILL_SEARCH: u32 = 0xFF_181818;
pub const TEXT_PRIMARY: u32 = 0xFF_FFFFFF;

// rgba(235,235,245,0.60) over #000000:
// 235 * 60 / 100 = 141; 235 * 60 / 100 = 141; 245 * 60 / 100 = 147.
pub const TEXT_SECONDARY: u32 = 0xFF_8D8D93;

// rgba(235,235,245,0.30) over #000000:
// round(235 * 30 / 100) = round(70.5) = 71;
// round(235 * 30 / 100) = round(70.5) = 71;
// round(245 * 30 / 100) = round(73.5) = 74.
pub const TEXT_TERTIARY: u32 = 0xFF_47474A;

// rgba(84,84,88,0.65) over #000000:
// round(84 * 65 / 100) = round(54.6) = 55;
// round(84 * 65 / 100) = round(54.6) = 55;
// round(88 * 65 / 100) = round(57.2) = 57.
pub const SEPARATOR: u32 = 0xFF_373739;

pub const ACCENT: u32 = 0xFF_FF6B5A;
pub const SYSTEM_RED: u32 = 0xFF_FF453A;
pub const SYSTEM_GREEN: u32 = 0xFF_30D158;

// rgba(255,255,255,0.12) over #000000:
// round(255 * 12 / 100) = round(30.6) = 31 for each channel.
pub const GLASS_TINT: u32 = 0xFF_1F1F1F;

// rgba(0,0,0,0.45) over #000000:
// 0 * 45 / 100 = 0 for each channel.
pub const GLASS_SELECTION: u32 = 0xFF_000000;

// rgba(0,0,0,0.20) over #000000:
// 0 * 20 / 100 = 0 for each channel.
pub const DIM_SCRIM: u32 = 0xFF_000000;

/// Source alpha for the translucent glass tokens. The color constants above
/// are the requested opaque over-black device values; renderers that place
/// glass over existing pixels use these alphas with the premultiplied source
/// token.
pub const GLASS_TINT_ALPHA: u8 = 31;
pub const GLASS_SELECTION_ALPHA: u8 = 115;
pub const DIM_SCRIM_ALPHA: u8 = 51;

/// The 0x00RRGGBB view of a device color, for the legacy token API.
pub const fn rgb(argb: u32) -> u32 {
    argb & 0x00FF_FFFF
}

/// Neutrals and semantic states per theme. The accent pair is separate
/// because it depends on the accent setting, not just the theme.
const fn neutral(theme: Theme, token: Token) -> u32 {
    match theme {
        Theme::Dark => match token {
            Token::Bg => rgb(BG_SYSTEM),
            Token::BgElevated => rgb(BG_GROUPED_CELL),
            Token::Surface => rgb(BG_TERTIARY),
            Token::SurfaceRaised => rgb(FILL_SEARCH),
            Token::TextPrimary => rgb(TEXT_PRIMARY),
            Token::TextSecondary => rgb(TEXT_SECONDARY),
            Token::TextTertiary => rgb(TEXT_TERTIARY),
            Token::Border => rgb(SEPARATOR),
            Token::Error | Token::Warning => rgb(SYSTEM_RED),
            Token::Success => rgb(SYSTEM_GREEN),
            Token::Info => rgb(ACCENT),
            Token::Shadow => rgb(BG_SYSTEM),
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

/// The accent pair: the hue itself, plus the color of content placed on the
/// hue. Coral is the FusionOS dark-palette accent.
const fn accent_color(accent: Accent, token: Token) -> u32 {
    match accent {
        Accent::Coral => match token {
            Token::Accent => rgb(ACCENT),
            Token::AccentContrast => rgb(BG_SYSTEM),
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

/// Resolve a legacy token to 0x00RRGGBB for the given theme and accent. This
/// is the only legacy color lookup app-facing code may use.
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
    if white >= black {
        0x00FF_FFFF
    } else {
        0
    }
}

/// Raw discriminant -> Token (the SYS_UI_TOKEN ABI's decode step).
/// Unknown values are None, never a panic.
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

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED: [(&str, u32); 14] = [
        ("BG_SYSTEM", 0xFF_000000),
        ("BG_GROUPED_CELL", 0xFF_1C1C1E),
        ("BG_TERTIARY", 0xFF_2C2C2E),
        ("FILL_SEARCH", 0xFF_181818),
        ("TEXT_PRIMARY", 0xFF_FFFFFF),
        ("TEXT_SECONDARY", 0xFF_8D8D93),
        ("TEXT_TERTIARY", 0xFF_47474A),
        ("SEPARATOR", 0xFF_373739),
        ("ACCENT", 0xFF_FF6B5A),
        ("SYSTEM_RED", 0xFF_FF453A),
        ("SYSTEM_GREEN", 0xFF_30D158),
        ("GLASS_TINT", 0xFF_1F1F1F),
        ("GLASS_SELECTION", 0xFF_000000),
        ("DIM_SCRIM", 0xFF_000000),
    ];

    #[test]
    fn palette_matches_reference_table() {
        let actual = [
            BG_SYSTEM,
            BG_GROUPED_CELL,
            BG_TERTIARY,
            FILL_SEARCH,
            TEXT_PRIMARY,
            TEXT_SECONDARY,
            TEXT_TERTIARY,
            SEPARATOR,
            ACCENT,
            SYSTEM_RED,
            SYSTEM_GREEN,
            GLASS_TINT,
            GLASS_SELECTION,
            DIM_SCRIM,
        ];

        let mut i = 0;
        while i < EXPECTED.len() {
            assert_eq!(actual[i], EXPECTED[i].1, "{}", EXPECTED[i].0);
            i += 1;
        }
    }

    #[test]
    fn glass_alphas_match_reference_sources() {
        assert_eq!(GLASS_TINT_ALPHA, 31);
        assert_eq!(GLASS_SELECTION_ALPHA, 115);
        assert_eq!(DIM_SCRIM_ALPHA, 51);
    }

    #[test]
    fn dark_legacy_tokens_use_the_fusionos_palette() {
        let coral = Accent::Coral;

        assert_eq!(color(Theme::Dark, coral, Token::Bg), rgb(BG_SYSTEM));
        assert_eq!(
            color(Theme::Dark, coral, Token::BgElevated),
            rgb(BG_GROUPED_CELL)
        );
        assert_eq!(
            color(Theme::Dark, coral, Token::Surface),
            rgb(BG_TERTIARY)
        );
        assert_eq!(
            color(Theme::Dark, coral, Token::SurfaceRaised),
            rgb(FILL_SEARCH)
        );
        assert_eq!(
            color(Theme::Dark, coral, Token::TextPrimary),
            rgb(TEXT_PRIMARY)
        );
        assert_eq!(
            color(Theme::Dark, coral, Token::TextSecondary),
            rgb(TEXT_SECONDARY)
        );
        assert_eq!(
            color(Theme::Dark, coral, Token::TextTertiary),
            rgb(TEXT_TERTIARY)
        );
        assert_eq!(color(Theme::Dark, coral, Token::Accent), rgb(ACCENT));
        assert_eq!(color(Theme::Dark, coral, Token::Border), rgb(SEPARATOR));
        assert_eq!(color(Theme::Dark, coral, Token::Error), rgb(SYSTEM_RED));
        assert_eq!(
            color(Theme::Dark, coral, Token::Success),
            rgb(SYSTEM_GREEN)
        );
    }
}