    fn event(&mut self, ev: Event, now: u64) {
        self.last_input = now;
        if let Event::Tap { x, y } = ev {
            if self.ripples.len() == MAX_RIPPLES {
                self.ripples.remove(0);
            }
            self.ripples.push((x, y, now));
        }

        // Back home outranks every other consumer and is safe to repeat: it
        // runs before the dock, overlay, sheet, keyboard and app dispatch.
        if ev == Event::KeyDown(KEY_ESCAPE) {
            if self.locked {
                self.unlock();
            } else {
                self.go_home();
            }
            return;
        }
        if self.locked {
            self.lock_event(ev);
            return;
        }
        // The app's bottom-edge minimise must never see the swipe that
        // returns home, so the swipe is consumed here and the armed drag and
        // zoom spring are wiped by go_home().
        if matches!(ev, Event::Swipe { dir: Dir::Up, .. }) && self.needs_home() {
            self.go_home();
            return;
        }

        // The dock remains a launcher even when another state would normally
        // consume input. Keep the complete gesture here so the following
        // DragStart/Release cannot also drive the newly opened app or sheet.
        let g = geo(self.w as i32, self.h as i32);
        match ev {
            Event::Tap { x, y } if hit(g.dock, x, y) => {
                self.start = (x, y);
                self.pressed = g.slot(x, y);
                self.pull = Pull::None;
                self.drag = None;
                return;
            }
            Event::DragStart { .. } if self.pressed.is_some() => return,
            Event::Drag { dx, dy, .. } if self.pressed.is_some() => {
                let (x, y) = (self.start.0 + dx, self.start.1 + dy);
                if self.pressed != g.slot(x, y) {
                    self.pressed = None;
                }
                return;
            }
            Event::Release { .. } if self.pressed.is_some() => {
                if let Some(i) = self.pressed.take() {
                    self.launch(i);
                }
                return;
            }
            _ => {}
        }

        if self.overlay != Overlay::None {
            self.overlay_event(ev);
            return;
        }
        if self.sheet != Sheet::None {
            self.sheet_event(ev);
            return;
        }

        let (w, h) = (self.w as i32, self.h as i32);
        match ev {
            Event::DragStart { x, y } => {
                self.start = (x, y);
                if y < h / 5 {
                    self.pull = if x < w / 2 { Pull::TopLeft } else { Pull::TopRight };
                } else if y > h / 2 && self.app.is_none() && !osk_is_open() && self.pressed.is_none() {
                    self.pull = Pull::Drawer;
                } else {
                    self.pull = Pull::None;
                    if self.app.is_some() {
                        self.app_event(ev, now);
                    }
                }
            }
            Event::Drag { dy, .. } => match self.pull {
                Pull::TopLeft | Pull::TopRight => {
                    let which = if self.pull == Pull::TopLeft { Overlay::Notes } else { Overlay::Control };
                    self.open_overlay(which);
                    self.overlay_pos = (dy * SCALE / (h / 3).max(1)).clamp(0, SCALE);
                }
                _ if self.app.is_some() => self.app_event(ev, now),
                _ => self.home_event(ev),
            },
            Event::Release { dy, .. } => {
                match self.pull {
                    Pull::TopLeft | Pull::TopRight => self.overlay_open = dy > (h / 20).max(1),
                    _ if self.app.is_some() => self.app_event(ev, now),
                    _ => self.home_event(ev),
                }
                self.pull = Pull::None;
            }
            Event::Swipe { x, y, y2, .. } if y < h / 5 && y2 > y => {
                self.open_overlay(if x < w / 2 { Overlay::Notes } else { Overlay::Control });
            }
            _ if self.app.is_some() => self.app_event(ev, now),
            _ => self.home_event(ev),
        }
    }