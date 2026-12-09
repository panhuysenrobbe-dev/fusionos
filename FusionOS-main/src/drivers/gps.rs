//! Mock GPS driver: a polled Brussels -> Antwerp drive, one fix per simulated
//! second.
//!
//! Coordinates are `f64` latitude/longitude in degrees, the representation the
//! Maps layer already uses (`maps::positioning::gnss_fixture::GnssFixGeometry`),
//! so a fix drops into `GnssFixGeometry { lat, lng, hdg, accuracy_m }` and then
//! `Camera::from` without any unit conversion.
//!
//! Like the other mock drivers this is update-on-poll: the caller passes
//! simulated milliseconds to [`Gps::tick`] and nothing runs on its own. No
//! thread, no clock, no allocation, no floating-point library, no `unsafe`.

/// Brussels: start of the mock drive (50.8503 N, 4.3517 E).
pub const BRUSSELS: LatLon = LatLon {
    lat: 50.8503,
    lng: 4.3517,
};

/// Antwerp: end of the mock drive (51.2194 N, 4.4025 E).
pub const ANTWERP: LatLon = LatLon {
    lat: 51.2194,
    lng: 4.4025,
};

/// One simulated second per fix.
pub const TICK_MS: u64 = 1_000;

/// Drive length: 120 fixes, i.e. 120 simulated seconds for the ~41 km route.
pub const DRIVE_SECONDS: u32 = 120;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LatLon {
    pub lat: f64,
    pub lng: f64,
}

/// Fix at simulated second `second`: smoothstep-eased straight line between the
/// two cities. After arrival the fix holds at Antwerp; the drive does not loop.
pub fn fix_at(second: u32) -> LatLon {
    let t = second.min(DRIVE_SECONDS) as f64 / DRIVE_SECONDS as f64;
    let eased = t * t * (3.0 - 2.0 * t);
    let blend = |from: f64, to: f64| from * (1.0 - eased) + to * eased;
    LatLon {
        lat: blend(BRUSSELS.lat, ANTWERP.lat),
        lng: blend(BRUSSELS.lng, ANTWERP.lng),
    }
}

/// One mock receiver. `seconds` is the simulated drive clock; `pending_ms` holds
/// the fraction of a second that has not yet produced a fix.
pub struct Gps {
    pending_ms: u64,
    seconds: u32,
}

impl Gps {
    pub const fn new() -> Self {
        Self {
            pending_ms: 0,
            seconds: 0,
        }
    }

    /// Current fix; Brussels before any time has passed.
    pub fn fix(&self) -> LatLon {
        fix_at(self.seconds)
    }

    pub fn seconds(&self) -> u32 {
        self.seconds
    }

    pub fn arrived(&self) -> bool {
        self.seconds >= DRIVE_SECONDS
    }

    /// Advance simulated time by `dt_ms`. Returns the newest fix when at least
    /// one [`TICK_MS`] boundary was crossed, otherwise `None`.
    pub fn tick(&mut self, dt_ms: u64) -> Option<LatLon> {
        self.pending_ms = self.pending_ms.saturating_add(dt_ms);
        if self.pending_ms < TICK_MS {
            return None;
        }
        let ticks = self.pending_ms / TICK_MS;
        self.pending_ms %= TICK_MS;
        self.seconds = self
            .seconds
            .saturating_add(ticks.min(u64::from(u32::MAX)) as u32);
        Some(self.fix())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_fix_is_brussels_and_advances_once_per_second() {
        let mut gps = Gps::new();
        assert_eq!(gps.fix(), BRUSSELS);
        assert_eq!(gps.seconds(), 0);
        assert!(!gps.arrived());

        assert_eq!(gps.tick(TICK_MS - 1), None);
        assert_eq!(gps.seconds(), 0);

        assert_eq!(gps.tick(1), Some(fix_at(1)));
        assert_eq!(gps.seconds(), 1);
        assert_ne!(gps.fix(), BRUSSELS);
        assert!(gps.fix().lat > BRUSSELS.lat);
    }

    #[test]
    fn drive_arrives_at_antwerp_and_holds() {
        let mut gps = Gps::new();
        let mut last = gps.fix();
        for _ in 0..DRIVE_SECONDS {
            if let Some(fix) = gps.tick(TICK_MS) {
                last = fix;
            }
        }
        assert_eq!(gps.seconds(), DRIVE_SECONDS);
        assert!(gps.arrived());
        assert!((last.lat - ANTWERP.lat).abs() < 1e-6);
        assert!((last.lng - ANTWERP.lng).abs() < 1e-6);

        let held = gps.tick(TICK_MS * 10);
        assert!(held.is_some_and(|fix| (fix.lat - ANTWERP.lat).abs() < 1e-6));
        assert!(gps.arrived());
    }

    #[test]
    fn every_step_is_a_small_forward_move() {
        let mut gps = Gps::new();
        let mut previous = gps.fix();
        let span = ANTWERP.lat - BRUSSELS.lat;
        for _ in 0..DRIVE_SECONDS {
            if let Some(fix) = gps.tick(TICK_MS) {
                assert!(fix.lat >= previous.lat);
                assert!((fix.lat - previous.lat) < span * 0.02);
                previous = fix;
            }
        }
    }
}