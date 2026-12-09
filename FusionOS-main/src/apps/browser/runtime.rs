//! Shared kernel-side Browser model for the thin ring-3 native application.
//!
//! The user task forwards real `UiEvent`s and presents damage. Rendering and
//! state live here so Agent tests can inspect the same model and glass frames
//! that the running app draws, without moving trusted glass/blur code to ring 3.

use alloc::string::{String, ToString};

use super::canvas::{FusionTheme, SurfaceCanvas, MAX_GLASS_FRAMES};
use super::engine::{LoadState, StubLoader};
use super::ui::{Layout, Rect};
use super::{BrowserApp, BrowserConfig, Key, Modifiers, UiEvent as BrowserEvent};
use crate::spinlock::IrqSpinLock;
use crate::ui::app::UiEvent;
use crate::ui::glass::GlassFrame;
use crate::ui::surface::SurfaceMut;

struct Shared {
    app: BrowserApp<FusionTheme>,
    loader: StubLoader,
}

impl Shared {
    fn new(width: i32, height: i32) -> Self {
        Self {
            app: BrowserApp::new(FusionTheme, BrowserConfig::default(), width, height),
            loader: StubLoader::default(),
        }
    }

    fn drive(&mut self) {
        self.app.drive(&mut self.loader);
        self.loader.pump(self.app.browser_mut());
    }
}

static SHARED: IrqSpinLock<Option<Shared>> = IrqSpinLock::new(None);

/// Observable state from the exact model used by the ring-3 app.
#[derive(Clone, Debug)]
pub struct BrowserSnapshot {
    pub layout: Layout,
    pub active_url: Option<String>,
    pub load_state: LoadState,
    pub tab_count: usize,
    pub address_text: String,
    pub address_focused: bool,
}

/// One rendered frame plus its executable Phase 2 material records.
pub struct BrowserFrame {
    pub snapshot: BrowserSnapshot,
    glass_frames: [Option<GlassFrame>; MAX_GLASS_FRAMES],
    glass_count: usize,
}

impl BrowserFrame {
    pub fn glass_count(&self) -> usize {
        self.glass_count
    }

    pub fn glass_frame(&self, index: usize) -> Option<&GlassFrame> {
        self.glass_frames.get(index).and_then(Option::as_ref)
    }

    /// Find a material by its BackdropBlur rectangle (Shadow is offset by the
    /// recipe, so command zero is intentionally not used for identification).
    pub fn glass_at(&self, rect: Rect) -> Option<&GlassFrame> {
        (0..self.glass_count.min(MAX_GLASS_FRAMES)).find_map(|index| {
            self.glass_frame(index).filter(|frame| {
                frame.command(1).is_some_and(|command| {
                    command.rect
                        == crate::ui::compositor::Rect::new(
                            rect.x,
                            rect.y,
                            rect.w.max(0) as u32,
                            rect.h.max(0) as u32,
                        )
                })
            })
        })
    }
}

fn snapshot_app(app: &BrowserApp<FusionTheme>) -> BrowserSnapshot {
    let active = app.browser().tabs.active();
    BrowserSnapshot {
        layout: app.chrome.layout.clone(),
        active_url: active.and_then(|tab| tab.url()).map(|url| url.to_string()),
        load_state: active
            .map(|tab| tab.state.clone())
            .unwrap_or(LoadState::Idle),
        tab_count: app.browser().tabs.len(),
        address_text: app.chrome.address.text.clone(),
        address_focused: app.chrome.address.focused,
    }
}

/// Reset between app/test lifetimes. No network or page process is torn down:
/// the only loader is the explicit in-memory placeholder `StubLoader`.
pub fn reset() {
    *SHARED.lock() = None;
}

/// Render into a real app surface or an offscreen QEMU test surface.
pub fn render(target: &mut SurfaceMut) -> BrowserFrame {
    let (width, height) = (target.width as i32, target.height as i32);
    let mut guard = SHARED.lock();
    if guard.is_none() {
        *guard = Some(Shared::new(width, height));
    }
    let shared = guard.as_mut().expect("Browser shared model initialized");
    shared.app.resize(width, height);
    shared.drive();
    // A fixed 16 ms native-frame step drives caret/ripple/load animations.
    // Repaint broadcasts still redraw immediately when semantic tokens change.
    shared.app.tick(16);
    let mut canvas = SurfaceCanvas::new(target);
    shared.app.draw(&mut canvas);
    let snapshot = snapshot_app(&shared.app);
    let (glass_frames, glass_count) = canvas.into_glass_frames();
    BrowserFrame {
        snapshot,
        glass_frames,
        glass_count,
    }
}

/// Snapshot the running model without drawing or altering its dirty state.
pub fn snapshot() -> Option<BrowserSnapshot> {
    SHARED
        .lock()
        .as_ref()
        .map(|shared| snapshot_app(&shared.app))
}

pub fn address_focused() -> bool {
    SHARED
        .lock()
        .as_ref()
        .is_some_and(|shared| shared.app.chrome.address.focused)
}

/// Map the production ABI event into Opus's richer browser-local event.
/// `Repaint` and `LongPress` have no Browser action; taps, OSK/physical keys,
/// modified shortcuts, and recognized content swipes map one-for-one.
pub fn map_event(event: UiEvent) -> Option<BrowserEvent> {
    match event {
        UiEvent::Tap { x, y } => Some(BrowserEvent::Tap { x, y }),
        UiEvent::Key(key) => Some(BrowserEvent::KeyDown {
            key: map_key(key),
            mods: Modifiers::default(),
        }),
        UiEvent::KeyMod {
            key,
            ctrl,
            alt,
            shift,
        } => Some(BrowserEvent::KeyDown {
            key: map_key(key),
            mods: Modifiers {
                ctrl,
                alt,
                shift,
                meta: false,
            },
        }),
        UiEvent::Swipe { x, y, dx, dy } => Some(BrowserEvent::Swipe {
            x,
            y,
            dx,
            dy,
            // FusionOS's gesture ABI carries classified direction/deltas, not
            // a duration. Opus currently ignores this field; zero is honest.
            duration_ms: 0,
        }),
        UiEvent::LongPress { .. } | UiEvent::Repaint => None,
    }
}

fn map_key(key: char) -> Key {
    match key {
        '\n' | '\r' => Key::Enter,
        '\x08' => Key::Backspace,
        '\x7f' => Key::Delete,
        '\x1b' => Key::Escape,
        '\t' => Key::Tab,
        other => Key::Char(other),
    }
}

/// Deliver one event to the shared model and finish any placeholder load.
/// Returns true when Opus requests a redraw.
pub fn handle_event(event: UiEvent, width: i32, height: i32) -> bool {
    let Some(event) = map_event(event) else {
        return false;
    };
    let mut guard = SHARED.lock();
    if guard.is_none() {
        *guard = Some(Shared::new(width, height));
    }
    let shared = guard.as_mut().expect("Browser shared model initialized");
    shared.app.resize(width, height);
    let changed = shared.app.handle_event(&event);
    shared.drive();
    changed
}

/// Retained for the ring-3 syscall ABI. Browser 3c never requests application
/// closure: closing the last tab opens a fresh fusionOS new-tab page instead.
pub fn take_close_request() -> bool {
    false
}
