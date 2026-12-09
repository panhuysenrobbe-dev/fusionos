        osk_set_screen(self.w as i32, self.h as i32);
        while let Some(ev) = ui::pop_event() {
            // Escape and an upward swipe reach the shell before the keyboard
            // can swallow them.
            let home_key = ev == Event::KeyDown(KEY_ESCAPE)
                || matches!(ev, Event::Swipe { dir: Dir::Up, .. });
            if home_key || self.locked || !osk_event(ev) {
                self.event(ev, now);
            }
            self.apply_osk_keys();
        }