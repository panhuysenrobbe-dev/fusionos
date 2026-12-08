// --- Settings: "Remove key" ------------------------------------------------

/// Clears the DeepSeek API key stored by the browser. Clicks arm
/// `shell::remove_key()`, which the wasm host polls as `os_key_removed()`
/// and answers with `localStorage.removeItem`.
pub struct RemoveKey {
    done: bool,
}

impl RemoveKey {
    pub const fn new() -> Self {
        RemoveKey { done: false }
    }

    fn rect(body: shell::R) -> shell::R {
        let k = (body.2 / 360).max(1);
        let h = 52 * k;
        (body.0 + 16 * k, body.1 + body.3 - h - 20 * k, body.2 - 32 * k, h)
    }

    pub fn event(&mut self, ev: crate::ui::Event, body: shell::R) -> bool {
        if let crate::ui::Event::Tap { x, y } = ev {
            if !self.done && shell::hit(Self::rect(body), x, y) {
                shell::remove_key();
                self.done = true;
                return true;
            }
        }
        false
    }

    pub fn draw(&self, t: &mut crate::surface::SurfaceMut, body: shell::R) {
        let k = (body.2 / 360).max(1);
        let r = Self::rect(body);
        let th = shell::theme();
        let (label, fg, bg) = if self.done {
            ("API key removed", shell::muted() | 0xFF00_0000, shell::mix(th.surface(), th.text(), 18) | 0xFF00_0000)
        } else {
            ("Remove key", th.on_accent() | 0xFF00_0000, th.accent_colour() | 0xFF00_0000)
        };
        shell::rrect(t, r, 14 * k, bg, 255, 235);
        let size = 18 * k;
        let x = r.0 + (r.2 - crate::font::measure(label, size)) / 2;
        crate::font::draw(t, label, x, r.1 + (r.3 - size) / 2, size, fg);
    }
}