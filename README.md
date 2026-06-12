# artificial-horizon

A full artificial horizon (attitude indicator) for your terminal, written in
Rust with [ratatui]. Run it in [Termux] on an Android phone and the horizon
follows your phone's real movements through the [Termux:API] sensor bridge —
tilt the phone and watch the sky and ground swing exactly like the instrument
in a cockpit.

```
            · ·  ▽  · ·                 sky pointer + fixed bank scale
        ┼      ▲       ┼                (10/20/30/45/60°)
           ────20────
     blue   ────10────    sky           pitch ladder, 5° rungs,
    ═══════════════════════ horizon    10° rungs labelled
     brown  ────10────    ground
   ━━━━━━ ●  ━━━━━━                     fixed miniature aircraft
```

No phone handy? `--demo` mode flies a lazy figure-eight on any machine
(Linux/macOS), and the arrow keys let you fly it by hand.

## What's inside

- Classic round instrument: blue-over-brown, crisp horizon line, pitch ladder
  with degree labels, fixed bank scale with a moving sky pointer, fixed
  miniature aircraft. Drawn at half-cell resolution with `▀` half-blocks.
- Live sensor input from `termux-sensor` (accelerometer by default, or the
  gyro-fused rotation vector with `--rotation`).
- Exponential low-pass smoothing (`-`/`+` adjust it live).
- Calibration: press `c` to define "level" as however you're holding the
  phone right now.
- Portrait and landscape holds (`o` cycles).
- Graceful degradation: no Termux:API → clear hint + automatic demo mode.

## Setup on the phone (Termux)

1. Install **Termux** and the **Termux:API app** — both from
   [F-Droid](https://f-droid.org/en/packages/com.termux.api/). The companion
   app is mandatory: `termux-sensor` silently hangs without it.
2. In Termux:

   ```sh
   pkg install rust git termux-api
   git clone https://github.com/abod707/artificial-horizon
   cd artificial-horizon
   cargo build --release        # first build ≈ a few minutes on a phone
   ./target/release/artificial-horizon
   ```

3. Hold the phone upright (portrait, screen toward you), press `c` to zero,
   and tilt away.

## Usage

```
artificial-horizon [FLAGS]

  --demo            start in demo mode (no sensors needed)
  --rotation        use the rotation-vector sensor (fused, smoother)
  --sensor <name>   override the termux-sensor match string
  --rate <ms>       sensor delay in milliseconds   [default: 60]
  --alpha <0..1>    smoothing factor, 1 = none     [default: 0.25]
  --snapshot        print one colored frame and exit
  --att <p,r>       attitude for --snapshot, e.g. --att 10,-30
```

| Key     | Action                                       |
| ------- | -------------------------------------------- |
| `q`/Esc | quit (also releases the Android sensors)     |
| `c`     | calibrate: treat the current hold as level   |
| `r`     | clear calibration                            |
| `d`     | toggle demo ↔ live sensors                   |
| `o`     | cycle portrait / landscape-left / landscape-right |
| `-` `+` | less / more smoothing                        |
| space   | pause                                        |
| `←↑↓→`  | fly by hand (demo mode)                      |
| `a`     | toggle the demo autopilot animation          |
| `0`     | reset manual demo input                      |

## How it works

```
Android sensors ──> termux-sensor (child process, JSON stream on stdout)
                        │
                        ▼
                background thread: serde_json StreamDeserializer,
                gravity vector → pitch & roll trigonometry
                        │  std::sync::mpsc channel
                        ▼
                main thread: low-pass filter → calibration → ratatui
                draw loop at ~30 fps
```

- **Sensing.** The accelerometer at rest measures the reaction to gravity — a
  vector pointing *up*, expressed in the phone's axes. Two `atan2` calls turn
  that into pitch and roll (`sensor.rs`). With `--rotation`, Android's own
  sensor fusion supplies a quaternion and we pull the world-up vector out of
  it — then the very same trigonometry applies.
- **Drawing.** The renderer never draws a "rotated horizon". Instead, for
  every cell it asks the inverse question: *rotate this cell's coordinates by
  −roll, shift by pitch — is that above or below the horizon?* (`ui.rs`).
  Sampling twice per cell and using the `▀` half-block doubles the vertical
  resolution.
- **Threads.** The sensor pipeline lives on its own thread so a stalled
  `termux-sensor` can never freeze the UI; samples cross over a channel, and
  on quit the app kills the child and runs `termux-sensor -c` so the sensors
  don't keep draining your battery.

## Testing without a phone

```sh
cargo test          # math + parser + headless rendering tests
cargo run -- --demo # fly the simulated horizon
cargo run -- --snapshot --att 5,-20   # print one colored frame
```

## Troubleshooting

- **"could not run termux-sensor"** — `pkg install termux-api`, and install
  the Termux:API *app* from F-Droid (the pkg is just the CLI shim).
- **Stuck on "waiting for … data"** — the Termux:API app is missing or was
  denied sensor permission, or your phone names the sensor unusually: run
  `termux-sensor -l` and pass e.g. `--sensor "icm4x6xx"`.
- **Horizon moves the wrong way for how you hold the phone** — press `o` to
  cycle orientations.
- **Jittery** — more smoothing (`-`), or try `--rotation`.
- **Sensor seems stuck after a crash** — run `termux-sensor -c` once.

## License

MIT

[ratatui]: https://ratatui.rs
[Termux]: https://termux.dev
[Termux:API]: https://wiki.termux.com/wiki/Termux:API
