    /// Return every transient surface to the same clean Home state. Callable
    /// any number of times in a row, from any state.
    fn go_home(&mut self) {
        osk_hide();
        osk_clear_pending();
        self.app = None;
        self.zoom = Spring::default();
        self.layer_dirty = false;
        self.overlay = Overlay::None;
        self.overlay_pos = 0;
        self.overlay_open = false;
        self.sheet = Sheet::None;
        self.sheet_pos = 0;
        self.sheet_open = false;
        self.pull = Pull::None;
        self.drag = None;
        self.pressed = None;
        self.start = (0, 0);
        self.typing = false;
        self.reply = false;
        self.key_focus = false;
        self.key_input.clear();
        self.home_damage = Some(self.full());
        self.dirty = Some(self.full());
    }