//! Demo attitude source: a gentle, plausible "flight" computed from elapsed
//! time, so the instrument works anywhere — no phone, no sensors.
//!
//! Also doubles as a manual trainer: arrow keys add an offset on top of the
//! animation (or fly entirely by hand with the animation paused).

use std::time::Instant;

use crate::attitude::{Attitude, wrap_deg};

pub struct Demo {
    start: Instant,
    /// Manual stick input from the arrow keys.
    pub manual: Attitude,
    /// When false, only the manual offset moves the horizon.
    pub animate: bool,
}

impl Demo {
    pub fn new() -> Self {
        Self { start: Instant::now(), manual: Attitude::default(), animate: true }
    }

    /// Attitude for "now": two slow sine waves at unrelated frequencies make
    /// a lazy figure-eight that never quite repeats.
    pub fn attitude(&self) -> Attitude {
        let t = self.start.elapsed().as_secs_f64();
        let (mut pitch, mut roll) = (0.0, 0.0);
        if self.animate {
            pitch = 12.0 * (0.35 * t).sin() + 3.0 * (1.1 * t).sin();
            roll = 28.0 * (0.22 * t).sin() + 5.0 * (0.9 * t + 1.3).sin();
        }
        Attitude::new(
            (pitch + self.manual.pitch_deg).clamp(-90.0, 90.0),
            wrap_deg(roll + self.manual.roll_deg),
        )
    }

    pub fn nudge(&mut self, dpitch: f64, droll: f64) {
        self.manual.pitch_deg = (self.manual.pitch_deg + dpitch).clamp(-90.0, 90.0);
        self.manual.roll_deg = wrap_deg(self.manual.roll_deg + droll);
    }

    pub fn reset_manual(&mut self) {
        self.manual = Attitude::default();
    }
}
