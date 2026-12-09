//! Semantic colour tokens (0xAARRGGBB, dark appearance only).
//!
//! Every painter reads a token from this table; no colour literal may exist
//! outside this file. The values are the dark-only palette of the design
//! spec: alpha is baked in for the `rgba()` entries so a painter can blit a
//! token directly to the framebuffer's 0xAARRGGBB surface (0x4000_0000,
//! stride 4320) without a second conversion step.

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

/// WCAG sRGB linear channel values x 1,000,000, rounded. A table keeps
/// per-pixel luminance allocation-free and free of float/SSE state.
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

/// WCAG relative luminance of a token colour, scaled by 1,000,000. The glass
/// layer uses it for the adaptive-tint decision (black 25% when mean
/// luminance > 0.5). Alpha is ignored: it is applied at composite time.
pub const fn luminance(color: u32) -> u32 {
    let r = SRGB_LINEAR[((color >> 16) & 0xff) as usize];
    let g = SRGB_LINEAR[((color >> 8) & 0xff) as usize];
    let b = SRGB_LINEAR[(color & 0xff) as usize];
    ((2_126 * r as u64 + 7_152 * g as u64 + 722 * b as u64) / 10_000) as u32
}

/// WCAG contrast ratio x 1000 (4.5:1 is 4500).
pub const fn contrast_ratio_milli(foreground: u32, background: u32) -> u32 {
    let a = luminance(foreground);
    let b = luminance(background);
    let (high, low) = if a >= b { (a, b) } else { (b, a) };
    (high + 50_000) * 1_000 / (low + 50_000)
}

/// Keep `foreground` when it passes AA; otherwise pick the black/white that
/// contrasts better with the actual backdrop. Used for text over glass and
/// over native artwork, where a token pair alone cannot guarantee AA.
pub const fn accessible_text(foreground: u32, background: u32) -> u32 {
    if contrast_ratio_milli(foreground, background) >= 4_500 {
        return foreground;
    }
    let white = contrast_ratio_milli(0x00FF_FFFF, background);
    let black = contrast_ratio_milli(0x0000_0000, background);
    if white >= black {
        0x00FF_FFFF
    } else {
        0x0000_0000
    }
}