if ev == Event::KeyDown(KEY_ESCAPE)
    || (self.app.is_some() && matches!(ev, Event::Swipe { dir: Dir::Up, .. }))
{
    if self.locked {
        self.unlock();
    }
    self.go_home();
    return;
}