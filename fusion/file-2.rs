    /// True while anything but Home itself owns the screen, or a gesture is
    /// still armed from an earlier one. Both are wiped by `go_home`.
    fn needs_home(&self) -> bool {
        self.app.is_some()
            || self.overlay != Overlay::None
            || (self.sheet != Sheet::None && self.pull != Pull::Drawer)
            || osk_is_open()
            || self.drag.is_some()
            || self.pressed.is_some()
            || self.typing
            || self.reply
            || self.key_focus
    }