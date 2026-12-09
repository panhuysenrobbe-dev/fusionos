//! Semantic color tokens (spec [1]).
//!
//! Colors are stored as 0xAARRGGBB (sRGB). Composition is performed in
//! linear light; the final write is converted back to sRGB.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Token {
    BgSystem,
    BgGroupedCell,
    BgTertiary,
    FillSearch,
    TextPrimary,
    TextSecondary,
    TextTertiary,
    Separator,
    Accent,
    SystemRed,
    SystemGreen,
    GlassTint,
    GlassSelection,
    DimScrim,
}

pub const ALL: [Token; 14] = [
    Token::BgSystem,
    Token::BgGroupedCell,
    Token::BgTertiary,
    Token::FillSearch,
    Token::TextPrimary,
    Token::TextSecondary,
    Token::TextTertiary,
    Token::Separator,
    Token::Accent,
    Token::SystemRed,
    Token::SystemGreen,
    Token::GlassTint,
    Token::GlassSelection,
    Token::DimScrim,
];

pub const BG_SYSTEM: u32 = 0xFF00_0000;
pub const BG_GROUPED_CELL: u32 = 0xFF1C_1C1E;
pub const BG_TERTIARY: u32 = 0xFF2C_2C2E;
pub const FILL_SEARCH: u32 = 0xFF18_1818;
pub const TEXT_PRIMARY: u32 = 0xFFFF_FFFF;
pub const TEXT_SECONDARY: u32 = 0x99EB_EBF5;
pub const TEXT_TERTIARY: u32 = 0x4CEB_EBF5;
pub const SEPARATOR: u32 = 0xA554_5458;
pub const ACCENT: u32 = 0xFFFF_6B5A;
pub const SYSTEM_RED: u32 = 0xFFFF_453A;
pub const SYSTEM_GREEN: u32 = 0xFF30_D158;
pub const GLASS_TINT: u32 = 0x1EFF_FFFF;
pub const GLASS_SELECTION: u32 = 0x7200_0000;
pub const DIM_SCRIM: u32 = 0x3300_0000;

/// Spec [3] specular edge: white 35% at the top-left fading to white 8% at
/// the bottom-right. Not part of the token enum: it is a material parameter,
/// not a semantic colour.
pub const SPECULAR_EDGE_START: u32 = 0x59FF_FFFF;
pub const SPECULAR_EDGE_END: u32 = 0x14FF_FFFF;

pub fn token_from_raw(raw: u64) -> Option<Token> {
    match raw {
        0 => Some(Token::BgSystem),
        1 => Some(Token::BgGroupedCell),
        2 => Some(Token::BgTertiary),
        3 => Some(Token::FillSearch),
        4 => Some(Token::TextPrimary),
        5 => Some(Token::TextSecondary),
        6 => Some(Token::TextTertiary),
        7 => Some(Token::Separator),
        8 => Some(Token::Accent),
        9 => Some(Token::SystemRed),
        10 => Some(Token::SystemGreen),
        11 => Some(Token::GlassTint),
        12 => Some(Token::GlassSelection),
        13 => Some(Token::DimScrim),
        _ => None,
    }
}

pub const fn color(token: Token) -> u32 {
    match token {
        Token::BgSystem => BG_SYSTEM,
        Token::BgGroupedCell => BG_GROUPED_CELL,
        Token::BgTertiary => BG_TERTIARY,
        Token::FillSearch => FILL_SEARCH,
        Token::TextPrimary => TEXT_PRIMARY,
        Token::TextSecondary => TEXT_SECONDARY,
        Token::TextTertiary => TEXT_TERTIARY,
        Token::Separator => SEPARATOR,
        Token::Accent => ACCENT,
        Token::SystemRed => SYSTEM_RED,
        Token::SystemGreen => SYSTEM_GREEN,
        Token::GlassTint => GLASS_TINT,
        Token::GlassSelection => GLASS_SELECTION,
        Token::DimScrim => DIM_SCRIM,
    }
}

/// sRGB byte to linear, scaled by 1,000,000.
#[rustfmt::skip]
const SRGB_TO_LINEAR_LUT: [u32; 256] = [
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

pub fn srgb_to_linear_channel(srgb: u8) -> u32 {
    SRGB_TO_LINEAR_LUT[srgb as usize]
}

pub fn linear_to_srgb_channel(linear: u32) -> u8 {
    let mut low = 0usize;
    let mut high = 255usize;
    while low < high {
        let mid = (low + high) / 2;
        if SRGB_TO_LINEAR_LUT[mid] < linear {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low as u8
}

/// Blends two sRGB colours in linear light. `alpha` is 0..=255; the result
/// carries the background's alpha byte.
pub fn blend_linear(bg_srgb: u32, fg_srgb: u32, alpha: u8) -> u32 {
    if alpha == 0 {
        return bg_srgb;
    }
    if alpha == 255 {
        return (fg_srgb & 0x00FF_FFFF) | (bg_srgb & 0xFF00_0000);
    }
    let a = alpha as u32;
    let inverse = 255 - a;
    let channel = |shift: u32| {
        let bg = srgb_to_linear_channel(((bg_srgb >> shift) & 0xff) as u8) as u64;
        let fg = srgb_to_linear_channel(((fg_srgb >> shift) & 0xff) as u8) as u64;
        (linear_to_srgb_channel(((bg * inverse as u64 + fg * a as u64) / 255) as u32) as u32)
            << shift
    };
    (bg_srgb & 0xFF00_0000) | channel(16) | channel(8) | channel(0)
}