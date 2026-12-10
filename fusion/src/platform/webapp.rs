//! WebAppContainer: one web target (WhatsApp, Instagram, TikTok) hosted in a
//! contained view — identity header, sandboxed content area, no page renderer.
//!
//! Force Shield. The OS already classifies a finished gesture as a tap or a
//! swipe (`crate::ui::SLOP` / `Dir::of`), and the shell forwards a swipe as
//! `Event::Swipe`, never as `Event::Tap`. The shield adds the missing veto:
//! a swipe never clicks and never navigates, and a tap that belongs to the
//! swipe that just ended (`VETO_MS`) is swallowed too.
//!
//! Every colour is a `theme::Token` resolved through `shell::argb`; this file
//! contains no colour literals.

use crate::font;
use crate::shell::{self, App, R};
use crate::surface::SurfaceMut;
use crate::theme::Token;
use crate::ui::Event;

/// A tap this soon after a swipe belongs to that swipe and is not a click.
const VETO_MS: u64 = 250;

/// One hosted web target: the identity shown in the container header.
pub struct Target {
    pub name: &'static str,
    pub host: &'static str,
}

pub const TARGETS: [Target; 3] = [
    Target { name: "WhatsApp", host: "web.whatsapp.com" },
    Target { name: "Instagram", host: "www.instagram.com" },
    Target { name: "TikTok", host: "www.tiktok.com" },
];

const TITLE: &str = "Web App Container";
const STATUS_READY: &str = "Force Shield: tap opens, swipe never clicks";
const STATUS_SWIPE: &str = "swipe: no click, no navigation";
const STATUS_BLOCKED: &str = "tap blocked: it belongs to a swipe";
const STATUS_CLICK: [&str; 3] = [
    "click: opened WhatsApp",
    "click: opened Instagram",
    "click: opened TikTok",
];
const FOOTER: &str = "Sandboxed content area: no network stack, no page renderer";

pub struct WebAppContainer {
    target: usize,
    scroll: i32,
    status: &'static str,
    veto_at: Option<u64>,
}

impl WebAppContainer {
    pub fn new() -> Self {
        Self { target: 0, scroll: 0, status: STATUS_READY, veto_at: None }
    }
}

fn unit(body: R) -> i32 {
    (body.2 / 360).max(1)
}

fn header(body: R) -> R {
    let k = unit(body);
    (body.0 + 12 * k, body.1 + 8 * k, (body.2 - 24 * k).max(1), 56 * k)
}

fn status_rect(body: R) -> R {
    let k = unit(body);
    (body.0 + 12 * k, body.1 + 72 * k, (body.2 - 24 * k).max(1), 24 * k)
}

fn content(body: R) -> R {
    let k = unit(body);
    (body.0 + 12 * k, body.1 + 104 * k, (body.2 - 24 * k).max(1), (body.3 - 116 * k).max(1))
}

fn link_rect(body: R, i: usize, scroll: i32) -> R {
    let k = unit(body);
    let area = content(body);
    (area.0 + 12 * k, area.1 + 12 * k + i as i32 * 56 * k - scroll, (area.2 - 24 * k).max(1), 48 * k)
}

fn footer_rect(body: R, scroll: i32) -> R {
    let k = unit(body);
    let area = content(body);
    (
        area.0 + 12 * k,
        area.1 + 12 * k + TARGETS.len() as i32 * 56 * k - scroll,
        (area.2 - 24 * k).max(1),
        32 * k,
    )
}

fn max_scroll(body: R) -> i32 {
    let k = unit(body);
    let natural = 24 * k + TARGETS.len() as i32 * 56 * k + 32 * k;
    (natural - content(body).3).max(0)
}

fn inside(area: R, row: R) -> bool {
    row.1 >= area.1 && row.1 + row.3 <= area.1 + area.3
}

impl App for WebAppContainer {
    fn event(&mut self, ev: Event, body: R, now: u64) -> bool {
        match ev {
            Event::Tap { x, y } => {
                let blocked = matches!(self.veto_at, Some(at) if now.saturating_sub(at) <= VETO_MS);
                self.veto_at = None;
                if blocked {
                    self.status = STATUS_BLOCKED;
                    return true;
                }
                for i in 0..TARGETS.len() {
                    if shell::hit(link_rect(body, i, self.scroll), x, y) {
                        self.target = i;
                        self.status = STATUS_CLICK[i];
                        return true;
                    }
                }
                false
            }
            Event::Swipe { dy, .. } => {
                self.veto_at = Some(now);
                self.scroll = (self.scroll + dy).clamp(0, max_scroll(body));
                self.status = STATUS_SWIPE;
                true
            }
            Event::DragStart { .. } => {
                self.veto_at = None;
                false
            }
            _ => false,
        }
    }

    fn draw(&self, t: &mut SurfaceMut, body: R, _now: u64) {
        let k = unit(body);
        let head = header(body);
        shell::rrect(t, head, 16 * k, shell::argb(Token::SurfaceRaised), 250, 250);
        shell::text(t, head.0 + 14 * k, head.1 + 8 * k, 2 * k, shell::argb(Token::TextPrimary), TITLE);
        let target = &TARGETS[self.target];
        let name_x = head.0 + 14 * k;
        shell::text(t, name_x, head.1 + 34 * k, k, shell::argb(Token::TextPrimary), target.name);
        shell::text(
            t,
            name_x + font::measure(target.name, 8 * k) + 8 * k,
            head.1 + 34 * k,
            k,
            shell::argb(Token::TextSecondary),
            target.host,
        );

        let status = status_rect(body);
        shell::text(t, status.0, status.1 + 4 * k, k, shell::argb(Token::TextSecondary), self.status);

        let area = content(body);
        shell::rrect(t, area, 12 * k, shell::argb(Token::Bg), 250, 250);
        for i in 0..TARGETS.len() {
            let row = link_rect(body, i, self.scroll);
            if !inside(area, row) {
                continue;
            }
            shell::rrect(t, row, 8 * k, shell::argb(Token::SurfaceRaised), 255, 255);
            shell::text(t, row.0 + 12 * k, row.1 + 16 * k, 2 * k, shell::argb(Token::Accent), TARGETS[i].name);
        }
        let foot = footer_rect(body, self.scroll);
        if inside(area, foot) {
            shell::text(t, foot.0, foot.1 + 8 * k, k, shell::argb(Token::TextSecondary), FOOTER);
        }
    }

    #[cfg(feature = "demo-input")]
    fn demo_display(&self) -> Option<&str> {
        Some(self.status)
    }
}