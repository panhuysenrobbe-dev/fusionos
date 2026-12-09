//! Screen-density metrics shared by the agent chrome and home launcher.
//!
//! Small test panels and desktop framebuffer boots use the same 8 pt layout
//! grid as tall phone panels. Phone dimensions scale that grid by an integer
//! density derived from width, up to 3x at 1080 px. Every renderer and
//! hit-tester calls this same function; no widget owns a second layout.

/// The product layout grid at density 1x.
pub const GRID: i32 = 8;

/// Round a non-negative measurement down to the layout grid. Text widths and
/// responsive thumbnail sizes use this when content-driven geometry would
/// otherwise introduce an off-grid measurement.
pub const fn grid_down(value: i32) -> i32 {
    grid_down_scaled(value, 1)
}

/// Density-aware counterpart of grid_down.
pub const fn grid_down_scaled(value: i32, scale: i32) -> i32 {
    (value / (GRID * scale)) * (GRID * scale)
}

/// Round a non-negative measurement up to the layout grid.
pub const fn grid_up(value: i32) -> i32 {
    grid_up_scaled(value, 1)
}

/// Density-aware counterpart of grid_up.
pub const fn grid_up_scaled(value: i32, scale: i32) -> i32 {
    let unit = GRID * scale;
    ((value + unit - 1) / unit) * unit
}

/// Whether a concrete measurement lies on the 8 pt grid at its density.
pub const fn is_grid(value: i32, scale: i32) -> bool {
    value % (GRID * scale) == 0
}

/// Concrete pixel metrics for one screen size. Every field is a measurement
/// consumed by real layout, not a duplicate design-token declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UiMetrics {
    pub scale: i32,
    pub margin: i32,
    pub orb_radius: i32,
    pub prompt_h: i32,
    pub suggest_h: i32,
    pub gap: i32,
    pub conversation_top: i32,
    pub option_w: i32,
    pub option_row_h: i32,
    pub dock_h: i32,
    pub dock_icon: i32,
    pub grid_top: i32,
    pub grid_cell_h: i32,
    pub grid_icon: i32,
    pub page_dot: i32,
    pub page_dot_gap: i32,
}

impl UiMetrics {
    /// Space below the prompt/orb band for the dock and its top margin.
    pub const fn bottom_reserve(self) -> i32 {
        self.dock_h + self.margin
    }

    /// Assertable representation used by the spacing acceptance test.
    pub const fn measurements(self) -> [i32; 15] {
        [
            self.margin,
            self.orb_radius,
            self.prompt_h,
            self.suggest_h,
            self.gap,
            self.conversation_top,
            self.option_w,
            self.option_row_h,
            self.dock_h,
            self.dock_icon,
            self.grid_top,
            self.grid_cell_h,
            self.grid_icon,
            self.page_dot,
            self.page_dot_gap,
        ]
    }
}

/// Resolve metrics from both dimensions. The aspect-ratio check prevents a
/// wide desktop from being mistaken for a high-density portrait phone.
pub fn for_screen(w: u32, h: u32) -> UiMetrics {
    let portrait_phone = h as u64 >= w as u64 * 2;
    let scale = if portrait_phone {
        (w / 320).clamp(1, 3) as i32
    } else {
        1
    };
    UiMetrics {
        scale,
        margin: 16 * scale,
        orb_radius: 24 * scale,
        prompt_h: 40 * scale,
        suggest_h: 32 * scale,
        gap: 8 * scale,
        conversation_top: 64 * scale,
        option_w: 176 * scale,
        option_row_h: 32 * scale,
        dock_h: 48 * scale,
        dock_icon: 40 * scale,
        grid_top: 48 * scale,
        grid_cell_h: 64 * scale,
        grid_icon: 40 * scale,
        page_dot: 8 * scale,
        page_dot_gap: 8 * scale,
    }
}

/// Browser chrome geometry tokens. Keeping the values here makes the Browser
/// adapter a token lookup rather than a second hard-coded layout table.
pub mod browser {
    pub const RADIUS_PANEL: i32 = 18;
    pub const RADIUS_CONTROL: i32 = 12;
    pub const RADIUS_TAB: i32 = 10;
    pub const SPACE_XS: i32 = 4;
    pub const SPACE_S: i32 = super::GRID;
    pub const SPACE_M: i32 = 12;
    pub const CHROME_MARGIN: i32 = super::GRID;
    pub const TAB_STRIP_HEIGHT: i32 = 44;
    pub const TOOLBAR_HEIGHT: i32 = 56;
    pub const CONTROL_HEIGHT: i32 = 36;
    pub const ICON_SIZE: i32 = 18;
    pub const ICON_STROKE: i32 = 2;
    pub const HAIRLINE: i32 = 1;
    pub const TAB_MIN_WIDTH: i32 = 72;
    pub const TAB_MAX_WIDTH: i32 = 180;
    pub const LOAD_BAR_HEIGHT: i32 = 2;
    pub const TEXT_BODY: i32 = 17;
    pub const TEXT_CAPTION: i32 = 14;
    pub const GLASS_SPECULAR_HEIGHT: i32 = 24;
    pub const SWIPE_NAV_DISTANCE: i32 = 80;
}
