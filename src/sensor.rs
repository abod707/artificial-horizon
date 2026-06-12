//! Reading real attitude from the phone via Termux:API.
//!
//! How the plumbing works:
//!
//! ```text
//!  Android sensors ──> termux-sensor (child process, prints a JSON stream)
//!                           │ stdout
//!                           ▼
//!                   background thread (this module): parse JSON,
//!                   convert gravity vector → pitch/roll
//!                           │ std::sync::mpsc channel
//!                           ▼
//!                   main thread: smooth, calibrate, draw
//! ```
//!
//! The sensor work lives on its own thread so a slow or stalled
//! `termux-sensor` can never freeze the UI. The two threads communicate over
//! a channel: the sensor thread *moves* each `SensorEvent` into the channel
//! and the main thread takes ownership out the other end — no shared mutable
//! state, no locks.

use std::io::{BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use crate::attitude::Attitude;

/// Everything the sensor thread can tell the main thread.
pub enum SensorEvent {
    /// A fresh raw device-frame "up" vector. The main thread converts it to
    /// pitch/roll itself (the conversion depends on the current orientation
    /// setting, which lives over there).
    Sample { raw: [f64; 3] },
    /// Human-readable status ("waiting for sensor…").
    Status(String),
    /// Fatal for the sensor pipeline: main thread should fall back to demo mode.
    Failed(String),
}

/// How the phone is being held. Changes how axes map to pitch/roll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Upright, top edge up (the natural "instrument panel" hold).
    Portrait,
    /// Rotated counter-clockwise: top edge points left.
    LandscapeLeft,
    /// Rotated clockwise: top edge points right.
    LandscapeRight,
}

impl Orientation {
    pub fn next(self) -> Self {
        match self {
            Orientation::Portrait => Orientation::LandscapeLeft,
            Orientation::LandscapeLeft => Orientation::LandscapeRight,
            Orientation::LandscapeRight => Orientation::Portrait,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Orientation::Portrait => "portrait",
            Orientation::LandscapeLeft => "landscape-left",
            Orientation::LandscapeRight => "landscape-right",
        }
    }
}

/// Which physical sensor we ask Android for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    /// Gravity from the accelerometer. Every phone has one. Slightly noisy
    /// and fooled by linear shakes, but the low-pass filter tames it.
    Accelerometer,
    /// The "rotation vector": Android's own gyro+accel fusion, delivered as
    /// a quaternion. Smoother, but not present on every device.
    RotationVector,
}

impl SensorKind {
    /// The match string handed to `termux-sensor -s` (it does a
    /// case-insensitive "name contains" match against `termux-sensor -l`).
    pub fn default_query(self) -> &'static str {
        match self {
            SensorKind::Accelerometer => "accelerometer",
            SensorKind::RotationVector => "rotation vector",
        }
    }
}

pub struct SensorConfig {
    pub kind: SensorKind,
    /// Override for `-s` (some phones name sensors oddly; see `termux-sensor -l`).
    pub query: Option<String>,
    /// Delay between readings in ms (`-d`).
    pub delay_ms: u32,
}

/// Convert a *device-frame "up" vector* to pitch & roll.
///
/// The accelerometer at rest measures the reaction to gravity, i.e. a vector
/// pointing *up* in the world, expressed in the phone's own axes:
///   X = right edge, Y = top edge, Z = out of the screen.
///
/// Held upright in portrait, up ≈ (0, +9.81, 0). From there:
/// * lean the top of the phone back toward you  → up gains +Z → pitch up
/// * bank the right edge down                   → up gains −X → roll right
pub fn up_vector_to_attitude(up: [f64; 3], orientation: Orientation) -> Attitude {
    let [x, y, z] = up;
    // Re-map the screen-plane axes so "y" is always the edge currently
    // pointing at the sky. Z (out of the screen) is unaffected by rotating
    // the phone within its own plane.
    let (ex, ey) = match orientation {
        Orientation::Portrait => (x, y),
        Orientation::LandscapeLeft => (-y, x),
        Orientation::LandscapeRight => (y, -x),
    };
    // Bank: how far "up" has tipped sideways within the screen plane.
    // atan2(-ex, ey): right edge down → up tips toward −X → positive roll.
    let roll = (-ex).atan2(ey).to_degrees();
    // Pitch: how far "up" has left the screen plane.
    // Leaning back → up gains +Z → positive pitch (nose up).
    let pitch = z.atan2((ex * ex + ey * ey).sqrt()).to_degrees();
    Attitude::new(pitch, roll)
}

/// Rotation-vector samples are unit quaternions (x, y, z[, w]) describing the
/// device→world rotation. We only need *which way is up in device coordinates*:
/// that is the world Z axis pulled back into the device frame, which is the
/// third row of the rotation matrix. Then the same trig as the accelerometer
/// path applies — one shared formula, two sensors.
pub fn quaternion_to_up(values: &[f64]) -> Option<[f64; 3]> {
    let (x, y, z) = match values {
        [x, y, z, ..] => (*x, *y, *z),
        _ => return None,
    };
    // Some devices omit w; reconstruct it (quaternion is unit length).
    let w = match values.get(3) {
        Some(w) if w.is_finite() && w.abs() <= 1.0 => *w,
        _ => (1.0 - (x * x + y * y + z * z)).max(0.0).sqrt(),
    };
    Some([
        2.0 * (x * z - w * y),
        2.0 * (y * z + w * x),
        1.0 - 2.0 * (x * x + y * y),
    ])
}

/// Extract the `values` array from one `termux-sensor` JSON object, which
/// looks like: `{ "LSM6DSO Accelerometer": { "values": [0.1, 9.7, 0.4] } }`.
/// The sensor name key varies per phone, so we take the first (only) entry.
pub fn extract_values(v: &serde_json::Value) -> Option<Vec<f64>> {
    let obj = v.as_object()?;
    let (_name, inner) = obj.iter().next()?;
    let vals = inner.get("values")?.as_array()?;
    Some(vals.iter().filter_map(|x| x.as_f64()).collect())
}

/// Handle to the running sensor pipeline. Killing the child also ends the
/// reader thread (its stdout hits EOF).
pub struct SensorHandle {
    child: Child,
    _thread: JoinHandle<()>,
}

impl SensorHandle {
    /// Stop the child process and ask Android to release the sensors.
    /// Without `termux-sensor -c` the sensor can keep running in the
    /// Termux:API app and quietly drain the battery.
    pub fn shutdown(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = Command::new("termux-sensor")
            .arg("-c")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Spawn `termux-sensor` and a thread that parses its output forever,
/// pushing `SensorEvent`s into `tx`.
pub fn spawn(config: SensorConfig, tx: Sender<SensorEvent>) -> Result<SensorHandle, String> {
    let query = config
        .query
        .clone()
        .unwrap_or_else(|| config.kind.default_query().to_string());

    let child = Command::new("termux-sensor")
        .args(["-s", &query, "-d", &config.delay_ms.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();

    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return Err(format!(
                "could not run `termux-sensor` ({e}). Install it with `pkg install termux-api` \
                 and make sure the Termux:API companion app is installed."
            ));
        }
    };

    // `take()` moves stdout out of the Child (Option<ChildStdout>) so the
    // reader thread can own it while we keep the Child itself for kill().
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child stdout unavailable".to_string())?;

    let kind = config.kind;
    // `move` closure: ownership of `stdout`, `tx` and `kind` transfers into
    // the thread — they must outlive this function call (Rust Book ch. 16).
    let thread = std::thread::spawn(move || {
        let _ = tx.send(SensorEvent::Status(format!(
            "waiting for '{query}' data… (first reading can take a second)"
        )));
        read_stream(stdout, kind, &tx);
        // EOF: either we killed the child (normal quit) or termux-sensor
        // died on its own (Termux:API app missing is the usual culprit).
        let _ = tx.send(SensorEvent::Failed(
            "sensor stream ended — is the Termux:API app installed? (pkg install termux-api + \
             the Termux:API app from F-Droid). Showing demo mode."
                .to_string(),
        ));
    });

    Ok(SensorHandle { child, _thread: thread })
}

/// Parse the endless stream of pretty-printed JSON objects.
/// `StreamDeserializer` understands concatenated JSON values separated by
/// whitespace, which is exactly what termux-sensor prints.
fn read_stream<R: Read>(reader: R, kind: SensorKind, tx: &Sender<SensorEvent>) {
    let buffered = BufReader::new(reader);
    let stream = serde_json::Deserializer::from_reader(buffered).into_iter::<serde_json::Value>();

    for item in stream {
        let value = match item {
            Ok(v) => v,
            Err(_) => continue, // tolerate a malformed chunk, keep reading
        };
        let Some(values) = extract_values(&value) else { continue };

        // Ship plain data across the channel; the receiving side owns all
        // interpretation. Sending values is simpler (and safer) than trying
        // to share mutable state between threads.
        let event = match kind {
            SensorKind::Accelerometer => {
                if values.len() < 3 {
                    continue;
                }
                SensorEvent::Sample { raw: [values[0], values[1], values[2]] }
            }
            SensorKind::RotationVector => {
                let Some(up) = quaternion_to_up(&values) else { continue };
                SensorEvent::Sample { raw: up }
            }
        };
        // send() fails only when the receiver is gone (app quitting): stop.
        if tx.send(event).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
{
  "LSM6DSO Accelerometer Non-wakeup": {
    "values": [0.057, 9.776, 0.628]
  }
}
{
  "LSM6DSO Accelerometer Non-wakeup": {
    "values": [-4.9, 8.49, 0.0]
  }
}
"#;

    #[test]
    fn parses_termux_sensor_stream() {
        let stream = serde_json::Deserializer::from_str(SAMPLE).into_iter::<serde_json::Value>();
        let vals: Vec<Vec<f64>> = stream
            .filter_map(|v| v.ok())
            .filter_map(|v| extract_values(&v))
            .collect();
        assert_eq!(vals.len(), 2);
        assert_eq!(vals[0].len(), 3);
        assert!((vals[1][0] - -4.9).abs() < 1e-9);
    }

    #[test]
    fn level_portrait_is_level() {
        let a = up_vector_to_attitude([0.0, 9.81, 0.0], Orientation::Portrait);
        assert!(a.pitch_deg.abs() < 1e-6 && a.roll_deg.abs() < 1e-6);
    }

    #[test]
    fn right_edge_down_is_right_roll() {
        // Right edge toward the ground: "up" tips toward −X.
        let a = up_vector_to_attitude([-6.94, 6.94, 0.0], Orientation::Portrait);
        assert!((a.roll_deg - 45.0).abs() < 0.5, "roll = {}", a.roll_deg);
    }

    #[test]
    fn lean_back_is_pitch_up() {
        // Top leaning toward the user: "up" gains +Z.
        let a = up_vector_to_attitude([0.0, 6.94, 6.94], Orientation::Portrait);
        assert!((a.pitch_deg - 45.0).abs() < 0.5, "pitch = {}", a.pitch_deg);
    }

    #[test]
    fn landscape_left_level() {
        // Top pointing left → the phone's right edge (+X) points at the sky.
        let a = up_vector_to_attitude([9.81, 0.0, 0.0], Orientation::LandscapeLeft);
        assert!(a.pitch_deg.abs() < 1e-6 && a.roll_deg.abs() < 1e-6);
    }

    #[test]
    fn identity_quaternion_means_flat_on_table() {
        // Identity rotation = device axes aligned with world: phone flat,
        // screen up → up is +Z in device frame → pitch +90 (all sky).
        let up = quaternion_to_up(&[0.0, 0.0, 0.0, 1.0]).unwrap();
        assert!((up[2] - 1.0).abs() < 1e-9);
        let a = up_vector_to_attitude(up, Orientation::Portrait);
        assert!((a.pitch_deg - 90.0).abs() < 1e-6);
    }
}
