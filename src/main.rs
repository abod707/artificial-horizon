//! artificial-horizon — a terminal attitude indicator for Termux.
//!
//! Data flow per frame (≈30 fps):
//!   sensor thread → mpsc channel → App state → ui::draw
//!
//! Run `artificial-horizon --help` for flags. On a phone without the
//! Termux:API setup the app degrades gracefully into demo mode.

mod attitude;
mod demo;
mod sensor;
mod ui;

use std::io::stdout;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::crossterm::{cursor, execute};

use attitude::{Attitude, Calibration, LowPass};
use demo::Demo;
use sensor::{Orientation, SensorConfig, SensorEvent, SensorHandle, SensorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Reading real sensor data through termux-sensor.
    Live,
    /// Synthetic motion from `demo.rs`.
    Demo,
}

/// All state the UI needs. `ui::draw` borrows this immutably each frame —
/// a clean owner/borrower split: the event loop mutates, the renderer reads.
pub struct App {
    pub display: Attitude,
    pub raw: [f64; 3],
    pub mode: Mode,
    pub sensor_kind: SensorKind,
    pub orientation: Orientation,
    pub filter_alpha: f64,
    pub cal: Calibration,
    pub paused: bool,
    pub status: String,
}

impl App {
    pub fn mode_label(&self) -> &'static str {
        match self.mode {
            Mode::Live => "LIVE",
            Mode::Demo => "DEMO",
        }
    }
    pub fn sensor_label(&self) -> &'static str {
        match (self.mode, self.sensor_kind) {
            (Mode::Demo, _) => "simulated",
            (_, SensorKind::Accelerometer) => "accelerometer",
            (_, SensorKind::RotationVector) => "rotation vector",
        }
    }
}

struct Options {
    demo: bool,
    kind: SensorKind,
    query: Option<String>,
    delay_ms: u32,
    alpha: f64,
    snapshot: bool,
    snapshot_att: (f64, f64),
}

const HELP: &str = "\
artificial-horizon — attitude indicator TUI for Termux

USAGE: artificial-horizon [FLAGS]

  --demo            start in demo mode (no sensors needed)
  --rotation        use the rotation-vector sensor (fused, smoother)
  --sensor <name>   override the termux-sensor match string
                    (see `termux-sensor -l` for your phone's names)
  --rate <ms>       sensor delay in milliseconds   [default: 60]
  --alpha <0..1>    smoothing factor, 1 = none     [default: 0.25]
  --snapshot        print one rendered frame and exit (for testing)
  --att <p,r>       attitude for --snapshot, e.g. --att 10,-30
  -h, --help        this text

KEYS: q quit · c zero here · r un-zero · d demo · o rotate hold ·
      -/+ smoothing · space pause · arrows fly (demo) · a animate (demo)
";

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        demo: false,
        kind: SensorKind::Accelerometer,
        query: None,
        delay_ms: 60,
        alpha: 0.25,
        snapshot: false,
        snapshot_att: (7.0, -18.0),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => o.demo = true,
            "--rotation" => o.kind = SensorKind::RotationVector,
            "--sensor" => o.query = Some(args.next().ok_or("--sensor needs a value")?),
            "--rate" => {
                o.delay_ms = args
                    .next()
                    .ok_or("--rate needs a value")?
                    .parse()
                    .map_err(|e| format!("--rate: {e}"))?;
            }
            "--alpha" => {
                o.alpha = args
                    .next()
                    .ok_or("--alpha needs a value")?
                    .parse()
                    .map_err(|e| format!("--alpha: {e}"))?;
            }
            "--snapshot" => o.snapshot = true,
            "--att" => {
                let v = args.next().ok_or("--att needs a value like 10,-30")?;
                let (p, r) = v.split_once(',').ok_or("--att format is pitch,roll")?;
                o.snapshot_att = (
                    p.trim().parse().map_err(|e| format!("--att pitch: {e}"))?,
                    r.trim().parse().map_err(|e| format!("--att roll: {e}"))?,
                );
            }
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown flag '{other}' (try --help)")),
        }
    }
    Ok(o)
}

fn main() {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    // --snapshot: render one frame off-screen and print it. Lets you (and CI)
    // verify the drawing code on any machine, no phone required.
    if opts.snapshot {
        let app = App {
            display: Attitude::new(opts.snapshot_att.0, opts.snapshot_att.1),
            raw: [2.9, 9.2, 1.2],
            mode: Mode::Demo,
            sensor_kind: opts.kind,
            orientation: Orientation::Portrait,
            filter_alpha: opts.alpha,
            cal: Calibration::default(),
            paused: false,
            status: "snapshot".into(),
        };
        print!("{}", ui::snapshot_ansi(100, 30, &app));
        return;
    }

    // If the terminal is left in raw mode after a crash it looks "broken"
    // (no echo, no line feeds). This hook restores it before any panic
    // message is printed — do this in every ratatui app.
    let default_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_panic(info);
    }));

    if let Err(e) = run(opts) {
        restore_terminal();
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    restore_terminal();
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), LeaveAlternateScreen, cursor::Show);
}

fn run(opts: Options) -> Result<(), String> {
    enable_raw_mode().map_err(|e| e.to_string())?;
    execute!(stdout(), EnterAlternateScreen, cursor::Hide).map_err(|e| e.to_string())?;
    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend).map_err(|e| e.to_string())?;

    // The channel: sensor thread sends, we receive. Dropping `rx` (when this
    // function returns) makes the sender's `send` fail, which stops the thread.
    let (tx, rx) = channel::<SensorEvent>();

    let mut app = App {
        display: Attitude::default(),
        raw: [0.0; 3],
        mode: if opts.demo { Mode::Demo } else { Mode::Live },
        sensor_kind: opts.kind,
        orientation: Orientation::Portrait,
        filter_alpha: opts.alpha,
        cal: Calibration::default(),
        paused: false,
        status: String::new(),
    };

    let mut sensor_handle: Option<SensorHandle> = None;
    if app.mode == Mode::Live {
        let config = SensorConfig {
            kind: opts.kind,
            query: opts.query.clone(),
            delay_ms: opts.delay_ms,
        };
        match sensor::spawn(config, tx.clone()) {
            Ok(h) => sensor_handle = Some(h),
            Err(e) => {
                // No termux-sensor here (e.g. running on a laptop): demo mode.
                app.mode = Mode::Demo;
                app.status = e;
            }
        }
    } else {
        app.status = "demo mode — press d to try live sensors".into();
    }

    let mut filter = LowPass::new(opts.alpha);
    let mut demo = Demo::new();
    let mut latest_raw: Option<([f64; 3], Instant)> = None;
    let frame = Duration::from_millis(33); // ~30 fps

    'main: loop {
        let frame_start = Instant::now();

        // 1) Drain every pending sensor event (cheap; keeps only the newest).
        for ev in rx.try_iter() {
            match ev {
                SensorEvent::Sample { raw } => {
                    latest_raw = Some((raw, Instant::now()));
                    if app.mode == Mode::Live && !app.status.is_empty() {
                        app.status.clear(); // first data arrived: clear "waiting…"
                    }
                }
                SensorEvent::Status(s) => app.status = s,
                SensorEvent::Failed(s) => {
                    app.status = s;
                    app.mode = Mode::Demo;
                    if let Some(h) = sensor_handle.take() {
                        h.shutdown();
                    }
                }
            }
        }

        // 2) Compute the attitude to display.
        if !app.paused {
            let raw_attitude = match app.mode {
                Mode::Demo => demo.attitude(),
                Mode::Live => match latest_raw {
                    // Orientation is applied *here* so flipping it with `o`
                    // takes effect instantly, even between sensor samples.
                    Some((raw, _)) => {
                        app.raw = raw;
                        sensor::up_vector_to_attitude(raw, app.orientation)
                    }
                    None => Attitude::default(),
                },
            };
            filter.alpha = app.filter_alpha;
            app.display = app.cal.apply(filter.update(raw_attitude));
            if app.mode == Mode::Demo {
                app.raw = [0.0; 3];
            }
        }

        // 3) Draw.
        terminal.draw(|f| ui::draw(f, &app)).map_err(|e| e.to_string())?;

        // 4) Handle input for the rest of the frame budget.
        let budget = frame.saturating_sub(frame_start.elapsed());
        if event::poll(budget).map_err(|e| e.to_string())? {
            if let Event::Key(key) = event::read().map_err(|e| e.to_string())? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                let ctrl_c = key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break 'main,
                    _ if ctrl_c => break 'main,
                    KeyCode::Char('c') => {
                        // Zero on the *uncalibrated* smoothed value.
                        let current = filter.update(match app.mode {
                            Mode::Demo => demo.attitude(),
                            Mode::Live => latest_raw
                                .map(|(r, _)| sensor::up_vector_to_attitude(r, app.orientation))
                                .unwrap_or_default(),
                        });
                        app.cal.set_zero(current);
                        app.status = "zeroed — r to undo".into();
                    }
                    KeyCode::Char('r') => {
                        app.cal.clear();
                        app.status = "calibration cleared".into();
                    }
                    KeyCode::Char('d') => {
                        if app.mode == Mode::Demo {
                            // Try to go live (maybe the user just installed
                            // termux-api — no restart needed).
                            let config = SensorConfig {
                                kind: opts.kind,
                                query: opts.query.clone(),
                                delay_ms: opts.delay_ms,
                            };
                            match sensor::spawn(config, tx.clone()) {
                                Ok(h) => {
                                    sensor_handle = Some(h);
                                    app.mode = Mode::Live;
                                    latest_raw = None;
                                    filter.reset();
                                }
                                Err(e) => app.status = e,
                            }
                        } else {
                            if let Some(h) = sensor_handle.take() {
                                h.shutdown();
                            }
                            app.mode = Mode::Demo;
                            filter.reset();
                            app.status = "demo mode".into();
                        }
                    }
                    KeyCode::Char('o') => {
                        app.orientation = app.orientation.next();
                        app.status = format!("holding: {}", app.orientation.label());
                    }
                    KeyCode::Char('+') | KeyCode::Char('=') => {
                        app.filter_alpha = (app.filter_alpha + 0.05).clamp(0.01, 1.0);
                    }
                    KeyCode::Char('-') => {
                        app.filter_alpha = (app.filter_alpha - 0.05).clamp(0.01, 1.0);
                    }
                    KeyCode::Char(' ') => app.paused = !app.paused,
                    KeyCode::Char('a') if app.mode == Mode::Demo => {
                        demo.animate = !demo.animate;
                    }
                    KeyCode::Char('0') if app.mode == Mode::Demo => demo.reset_manual(),
                    KeyCode::Up if app.mode == Mode::Demo => demo.nudge(2.0, 0.0),
                    KeyCode::Down if app.mode == Mode::Demo => demo.nudge(-2.0, 0.0),
                    KeyCode::Left if app.mode == Mode::Demo => demo.nudge(0.0, -3.0),
                    KeyCode::Right if app.mode == Mode::Demo => demo.nudge(0.0, 3.0),
                    _ => {}
                }
            }
        }
    }

    // Clean shutdown: kill termux-sensor and release the Android sensors.
    if let Some(h) = sensor_handle.take() {
        h.shutdown();
    }
    Ok(())
}
