//! Camera app: mock V4L2 preview plus the coral shutter control.
//!
//! ## Frame layout (input and preview)
//!
//! The driver in [`crate::drivers::camera`] produces one contiguous
//! ARGB8888 frame:
//!
//! * format: `0xAARRGGBB`, one `u32` per pixel
//! * size: 1080 x 2340 pixels
//! * stride: 1080 pixels = 4320 bytes, no row padding
//! * total: 10_108_800 bytes = 2_527_200 pixels
//!
//! Two buffers of that size are owned here: `capture` receives the driver
//! frame and `preview` is the screen-sized surface registered with the
//! compositor as an [`ExtSurface`] (the 6.1 app-owned surface model).
//!
//! ## Display path
//!
//! `capture_and_draw` captures, copies the frame into the registered window
//! surface through [`compositor::with_window_surface`], paints the shutter,
//! and marks the window damaged. The frame loop's [`compositor::present`]
//! composites the damaged pixels into its display target. On riscv64 that
//! target is the framebuffer at `0x4000_0000`; this module never
//! dereferences that address.
//!
//! ## Deviations from the requested symbols
//!
//! * There is no `analyze_image()` entry point or vision bridge call in the
//!   inspected modules, so this file stops at the preview/shutter: capture
//!   file writing, AI hand-off, and the Glass response overlay are not here.
//! * No raw framebuffer write is performed; the existing compositor owns
//!   `0x4000_0000` and this app only draws into its registered surface.
//! * No camera app id exists in the inspected registry files, so `open`
//!   takes the caller's `app_id`.

use crate::drivers::camera::{self, Camera, CameraError};
use crate::ui::compositor::{self, CompError, ExtSurface, Rect, WindowId};
use crate::ui::surface::SurfaceMut;
use alloc::vec;
use alloc::vec::Vec;

/// `0xAARRGGBB` = alpha `0xFF`, `#FF6B5A`. Hue ~8 degrees, a warm
/// red-orange: the theme's Warm Coral accent.
pub const SHUTTER_COLOR: u32 = 0xFFFF_6B5A;

/// 96 px diameter: comfortably above the 44 px minimum touch target.
pub const SHUTTER_SIZE: u32 = 96;
/// Distance from the bottom edge of the 2340 px screen.
pub const SHUTTER_MARGIN: u32 = 120;

/// Exact hit-test rectangle: x 492, y 2124, 96 x 96 px.
pub const SHUTTER_X: i32 = (camera::WIDTH as i32 - SHUTTER_SIZE as i32) / 2;
pub const SHUTTER_Y: i32 =
    camera::HEIGHT as i32 - SHUTTER_SIZE as i32 - SHUTTER_MARGIN as i32;
pub const SHUTTER_W: u32 = SHUTTER_SIZE;
pub const SHUTTER_H: u32 = SHUTTER_SIZE;

const SHUTTER_RADIUS: i32 = (SHUTTER_SIZE / 2) as i32;

/// Hit test for the shutter's 96 x 96 px square.
pub fn hit_test(x: i32, y: i32) -> bool {
    x >= SHUTTER_X
        && x < SHUTTER_X + SHUTTER_W as i32
        && y >= SHUTTER_Y
        && y < SHUTTER_Y + SHUTTER_H as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppError {
    Camera(CameraError),
    Compositor(CompError),
    /// The app was closed before this operation.
    NotOpen,
    /// The window exists but currently has no drawable surface.
    NoSurface,
}

impl From<CameraError> for AppError {
    fn from(error: CameraError) -> Self {
        AppError::Camera(error)
    }
}

impl From<CompError> for AppError {
    fn from(error: CompError) -> Self {
        AppError::Compositor(error)
    }
}

pub struct CameraApp {
    cam: Camera,
    /// Scratch frame written by the driver.
    capture: Vec<u32>,
    /// Screen-sized ARGB8888 surface registered as the window's pixels.
    preview: Vec<u32>,
    window: Option<WindowId>,
}

impl CameraApp {
    /// Opens the mock sensor and registers a fullscreen, non-floatable
    /// camera window backed by `preview`.
    pub fn open(app_id: u32) -> Result<CameraApp, AppError> {
        let mut cam = Camera::open();
        cam.stream_on()?;

        let capture = vec![0u32; camera::FRAME_WORDS];
        let preview = vec![0u32; camera::FRAME_WORDS];
        let ext = ExtSurface {
            kva: preview.as_ptr() as usize,
            w: camera::WIDTH as u32,
            h: camera::HEIGHT as u32,
        };
        let window = compositor::register_window_with_surface(app_id, false, ext)?;
        if let Err(error) = compositor::focus(window) {
            let _ = compositor::kill(window);
            return Err(AppError::Compositor(error));
        }
        Ok(CameraApp {
            cam,
            capture,
            preview,
            window: Some(window),
        })
    }

    pub fn window_id(&self) -> Option<WindowId> {
        self.window
    }

    /// The registered screen-sized ARGB8888 surface (read-only).
    pub fn surface(&self) -> &[u32] {
        &self.preview
    }

    /// One preview frame: driver -> window surface -> shutter -> damage.
    pub fn capture_and_draw(&mut self) -> Result<(), AppError> {
        let id = self.window.ok_or(AppError::NotOpen)?;
        self.cam.capture_frame(&mut self.capture)?;

        let capture = &self.capture;
        compositor::with_window_surface(id, |dst| {
            blit_frame(dst, capture);
            draw_shutter(dst);
        })
        .ok_or(AppError::NoSurface)?;

        compositor::damage_window(
            id,
            Rect::new(0, 0, camera::WIDTH as u32, camera::HEIGHT as u32),
        );
        Ok(())
    }

    /// Stops the sensor and removes the window before the backing buffers
    /// drop (the ExtSurface lifetime contract).
    pub fn close(&mut self) {
        if let Some(id) = self.window.take() {
            let _ = compositor::kill(id);
        }
        self.cam.close();
    }
}

impl Drop for CameraApp {
    fn drop(&mut self) {
        self.close();
    }
}

/// Copies the ARGB8888 frame into the window surface 1:1. The mock preview
/// has exactly the screen dimensions, so no scaling is needed.
fn blit_frame(dst: &mut SurfaceMut, src: &[u32]) {
    for y in 0..camera::HEIGHT {
        for x in 0..camera::WIDTH {
            if let Some(&pixel) = src.get(y * camera::WIDTH + x) {
                dst.put_pixel(x as i32, y as i32, pixel);
            }
        }
    }
}

/// Filled coral circle inside the 96 x 96 px hit box.
fn draw_shutter(dst: &mut SurfaceMut) {
    let cx = SHUTTER_X + SHUTTER_RADIUS;
    let cy = SHUTTER_Y + SHUTTER_RADIUS;
    let r2 = SHUTTER_RADIUS * SHUTTER_RADIUS;
    for dy in -SHUTTER_RADIUS..SHUTTER_RADIUS {
        for dx in -SHUTTER_RADIUS..SHUTTER_RADIUS {
            if dx * dx + dy * dy <= r2 {
                dst.put_pixel(cx + dx, cy + dy, SHUTTER_COLOR);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutter_hit_box_is_96px_and_centered() {
        assert_eq!(SHUTTER_X, 492);
        assert_eq!(SHUTTER_Y, 2124);
        assert_eq!(SHUTTER_W, 96);
        assert_eq!(SHUTTER_H, 96);
        assert!(hit_test(492, 2124));
        assert!(hit_test(587, 2219));
        assert!(!hit_test(491, 2124));
        assert!(!hit_test(588, 2124));
        assert!(!hit_test(492, 2220));
    }
}