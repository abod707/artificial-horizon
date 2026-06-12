//! Attitude state: the two angles an artificial horizon displays.
//!
//! * `pitch` — nose up/down, in degrees. Positive = nose up (you see more sky).
//! * `roll`  — bank left/right, in degrees. Positive = banked right (right wing down).
//!
//! This module owns the *math* around those angles: smoothing (a low-pass
//! filter so the instrument doesn't jitter with every sensor tick) and
//! calibration (so you can zero the instrument in whatever position you're
//! holding the phone).

/// A single attitude reading. `Copy` because it is just two floats —
/// passing it around by value is cheaper and simpler than borrowing.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Attitude {
    pub pitch_deg: f64,
    pub roll_deg: f64,
}

impl Attitude {
    pub fn new(pitch_deg: f64, roll_deg: f64) -> Self {
        Self { pitch_deg, roll_deg }
    }
}

/// Wrap any angle into the (-180, 180] range.
///
/// Roll is a circular quantity: 179° and -179° are only 2° apart. Every time
/// we subtract or blend roll angles we must re-wrap, otherwise the instrument
/// would spin the long way round.
pub fn wrap_deg(mut a: f64) -> f64 {
    while a > 180.0 {
        a -= 360.0;
    }
    while a <= -180.0 {
        a += 360.0;
    }
    a
}

/// Shortest signed angular distance from `from` to `to`, in degrees.
fn ang_diff(from: f64, to: f64) -> f64 {
    wrap_deg(to - from)
}

/// Exponential low-pass filter.
///
/// Each new sample nudges the state toward itself by a factor `alpha`:
///   state += alpha * (sample - state)
///
/// * alpha = 1.0 → no smoothing (instrument follows the sensor exactly)
/// * alpha = 0.1 → heavy smoothing (slow, silky needle)
///
/// `state` is an `Option` because before the first sample arrives there is
/// nothing to smooth — `None` models "no value yet" without a magic number.
pub struct LowPass {
    pub alpha: f64,
    state: Option<Attitude>,
}

impl LowPass {
    pub fn new(alpha: f64) -> Self {
        Self { alpha: alpha.clamp(0.01, 1.0), state: None }
    }

    /// Feed one raw sample, get the smoothed attitude back.
    pub fn update(&mut self, sample: Attitude) -> Attitude {
        let next = match self.state {
            // First sample: adopt it as-is.
            None => sample,
            Some(prev) => Attitude {
                pitch_deg: prev.pitch_deg + self.alpha * (sample.pitch_deg - prev.pitch_deg),
                // Roll blends along the *shortest* arc (see wrap_deg).
                roll_deg: wrap_deg(prev.roll_deg + self.alpha * ang_diff(prev.roll_deg, sample.roll_deg)),
            },
        };
        self.state = Some(next);
        next
    }

    pub fn reset(&mut self) {
        self.state = None;
    }
}

/// Calibration offset: "treat the current attitude as level".
///
/// Useful because you rarely hold a phone perfectly vertical — press `c`
/// while holding it comfortably and the horizon centers itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Calibration {
    offset: Attitude,
}

impl Calibration {
    /// Capture `current` as the new zero point.
    pub fn set_zero(&mut self, current: Attitude) {
        self.offset = current;
    }

    pub fn clear(&mut self) {
        self.offset = Attitude::default();
    }

    pub fn is_active(&self) -> bool {
        self.offset.pitch_deg != 0.0 || self.offset.roll_deg != 0.0
    }

    /// Apply the offset to a raw attitude.
    pub fn apply(&self, raw: Attitude) -> Attitude {
        Attitude {
            pitch_deg: raw.pitch_deg - self.offset.pitch_deg,
            roll_deg: wrap_deg(raw.roll_deg - self.offset.roll_deg),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_keeps_range() {
        assert_eq!(wrap_deg(190.0), -170.0);
        assert_eq!(wrap_deg(-190.0), 170.0);
        assert_eq!(wrap_deg(45.0), 45.0);
        assert_eq!(wrap_deg(540.0), 180.0);
    }

    #[test]
    fn lowpass_first_sample_passes_through() {
        let mut f = LowPass::new(0.2);
        let a = f.update(Attitude::new(10.0, -5.0));
        assert_eq!(a, Attitude::new(10.0, -5.0));
    }

    #[test]
    fn lowpass_converges() {
        let mut f = LowPass::new(0.5);
        f.update(Attitude::new(0.0, 0.0));
        let mut last = Attitude::default();
        for _ in 0..30 {
            last = f.update(Attitude::new(20.0, 40.0));
        }
        assert!((last.pitch_deg - 20.0).abs() < 0.01);
        assert!((last.roll_deg - 40.0).abs() < 0.01);
    }

    #[test]
    fn lowpass_roll_takes_shortest_path() {
        let mut f = LowPass::new(0.5);
        f.update(Attitude::new(0.0, 179.0));
        let a = f.update(Attitude::new(0.0, -179.0));
        // Shortest path from 179 to -179 crosses 180, not 0.
        assert!(a.roll_deg.abs() > 178.0, "roll went the long way: {}", a.roll_deg);
    }

    #[test]
    fn calibration_zeroes() {
        let mut c = Calibration::default();
        c.set_zero(Attitude::new(7.0, -3.0));
        let a = c.apply(Attitude::new(7.0, -3.0));
        assert!(a.pitch_deg.abs() < 1e-9 && a.roll_deg.abs() < 1e-9);
    }
}
