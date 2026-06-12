//! Rendering: a classic "blue over brown" attitude indicator drawn with
//! plain terminal cells.
//!
//! The trick: instead of rotating the *horizon* and drawing it, we walk every
//! cell of the instrument and ask the inverse question — "where is this cell
//! relative to the horizon?" Rotate the cell's coordinates by −roll, shift by
//! pitch, and the sign of the resulting altitude says sky or ground. Per-cell
//! math like this is how shaders think, and it handles every roll angle with
//! no special cases.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use crate::App;

const SKY: Color = Color::Rgb(32, 116, 207);
const SKY_DIM: Color = Color::Rgb(20, 84, 158);
const GROUND: Color = Color::Rgb(128, 82, 28);
const GROUND_DIM: Color = Color::Rgb(94, 60, 20);
const LINE: Color = Color::Rgb(245, 245, 245);
const AIRCRAFT: Color = Color::Rgb(255, 196, 0);
const BEZEL: Color = Color::Rgb(22, 24, 28);

/// Degrees of pitch visible from the center to the top edge of the instrument.
const PITCH_FOV_HALF: f64 = 28.0;

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let [main, status] =
        Layout::vertical([Constraint::Min(8), Constraint::Length(1)]).areas(area);

    // Side panel only when there is room for it.
    let (instrument, panel) = if main.width >= 64 {
        let [i, p] =
            Layout::horizontal([Constraint::Min(40), Constraint::Length(26)]).areas(main);
        (i, Some(p))
    } else {
        (main, None)
    };

    draw_instrument(f, instrument, app);
    if let Some(panel) = panel {
        draw_panel(f, panel, app);
    }
    draw_status(f, status, app);
}

fn draw_instrument(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(" ARTIFICIAL HORIZON ")
        .title_alignment(ratatui::layout::Alignment::Center);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width < 10 || inner.height < 6 {
        return;
    }

    let att = app.display;
    let buf = f.buffer_mut();

    // --- Geometry -------------------------------------------------------
    // Terminal cells are roughly twice as tall as wide, so one row counts as
    // two vertical "units"; that keeps circles round and angles true.
    let cx = inner.x as f64 + (inner.width as f64 - 1.0) / 2.0;
    let cy = inner.y as f64 + (inner.height as f64 - 1.0) / 2.0;
    let height_units = inner.height as f64 * 2.0;
    // Vertical scale: units of altitude per degree of pitch.
    let k = (height_units / 2.0) / PITCH_FOV_HALF;

    let roll_rad = att.roll_deg.to_radians();
    let (sin_r, cos_r) = roll_rad.sin_cos();
    let pitch_off = att.pitch_deg * k;

    // Real attitude indicators are round. Everything is clipped to a disc;
    // outside it we paint a dark bezel.
    let disc_r = (height_units / 2.0).min(inner.width as f64 / 2.0) - 1.0;

    // What color is the world at screen point (sx, sy)?
    // Rotate by −roll, add the pitch offset: hy is the point's altitude
    // above the horizon (in units), hx its lateral distance from center.
    let world_color = |sx: f64, sy: f64| -> Color {
        if (sx * sx + sy * sy).sqrt() > disc_r {
            return BEZEL;
        }
        let hy = -sx * sin_r + sy * cos_r + pitch_off;
        if hy.abs() < 0.55 {
            return LINE; // the horizon itself: a crisp light line
        }
        // Subtle two-tone shading away from the horizon adds depth.
        match (hy > 0.0, hy.abs() > 14.0 * k) {
            (true, false) => SKY,
            (true, true) => SKY_DIM,
            (false, false) => GROUND,
            (false, true) => GROUND_DIM,
        }
    };

    // --- Pass 1: sky/ground fill at *half-cell* resolution --------------
    // A terminal cell is coarse, but the '▀' glyph splits it in two: paint
    // the top half with the foreground color and the bottom half with the
    // background color, and the vertical resolution doubles for free.
    for row in inner.y..inner.y + inner.height {
        for col in inner.x..inner.x + inner.width {
            let sx = col as f64 - cx;
            let sy = (cy - row as f64) * 2.0; // cell center, up is positive
            let top = world_color(sx, sy + 0.5);
            let bottom = world_color(sx, sy - 0.5);
            let cell = &mut buf[(col, row)];
            if top == bottom {
                cell.set_char(' ').set_bg(top);
            } else {
                cell.set_char('▀').set_fg(top).set_bg(bottom);
            }
        }
    }

    // --- Pass 1b: pitch ladder rungs every 5°, longer every 10° ---------
    // Walk along each rung in horizon space and stamp cells — walking the
    // line (instead of testing every cell) keeps the rungs contiguous.
    let to_screen = |hx: f64, hy: f64| -> (f64, f64) {
        let y = hy - pitch_off;
        let sx = hx * cos_r - y * sin_r;
        let sy = hx * sin_r + y * cos_r;
        (cx + sx, cy - sy / 2.0)
    };
    let mut p = -90.0_f64;
    while p <= 90.0 {
        if p != 0.0 {
            let half_len = if (p as i64) % 10 == 0 { 7.0 } else { 3.5 };
            let mut hx = -half_len;
            while hx <= half_len {
                let (x, y) = to_screen(hx, p * k);
                let (ux, uy) = (x - cx, (cy - y) * 2.0);
                if (ux * ux + uy * uy).sqrt() < disc_r - 0.5 {
                    let (col, row) = (x.round() as u16, y.round() as u16);
                    // Repaint the whole cell so the rung sits on a solid
                    // background — skip where it would cross the horizon.
                    let bg = world_color(ux, uy);
                    if bg != LINE && bg != BEZEL {
                        buf[(col, row)].set_char('─').set_fg(LINE).set_bg(bg);
                    }
                }
                hx += 0.8;
            }
        }
        p += 5.0;
    }

    // --- Pass 2: ladder number labels ------------------------------------
    let mut p = -90.0_f64;
    while p <= 90.0 {
        if p != 0.0 {
            let label = format!("{:.0}", p.abs());
            for side in [-1.0, 1.0] {
                let (x, y) = to_screen(side * 10.5, p * k);
                // Keep labels inside the instrument disc, clear of the scale.
                let (ux, uy) = (x - cx, (cy - y) * 2.0);
                if (ux * ux + uy * uy).sqrt() > disc_r - 3.0 {
                    continue;
                }
                let col = x.round() as i32 - if side < 0.0 { label.len() as i32 - 1 } else { 0 };
                let row = y.round() as i32;
                if row > inner.y as i32
                    && row < (inner.y + inner.height - 1) as i32
                    && col >= inner.x as i32
                    && col + label.len() as i32 <= (inner.x + inner.width) as i32
                {
                    buf.set_string(
                        col as u16,
                        row as u16,
                        &label,
                        Style::default().fg(LINE).add_modifier(Modifier::BOLD),
                    );
                }
            }
        }
        p += 10.0;
    }

    // --- Pass 3: bank scale (fixed) + sky pointer (moves with the horizon) -
    let radius = disc_r - 1.0;
    let put = |buf: &mut Buffer, ux: f64, uy: f64, ch: char, fg: Color, bold: bool| {
        let col = (cx + ux).round() as i32;
        let row = (cy - uy / 2.0).round() as i32;
        if col >= inner.x as i32
            && col < (inner.x + inner.width) as i32
            && row >= inner.y as i32
            && row < (inner.y + inner.height) as i32
        {
            let mut style = Style::default().fg(fg);
            if bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            let cell = &mut buf[(col as u16, row as u16)];
            cell.set_char(ch).set_style(style);
        }
    };

    for bank in [-60.0_f64, -45.0, -30.0, -20.0, -10.0, 10.0, 20.0, 30.0, 45.0, 60.0] {
        let b = bank.to_radians();
        // Sky-pointer convention: the pointer swings opposite the bank, so
        // the tick that *means* "30° right" sits left of the apex.
        let (tx, ty) = (-radius * b.sin(), radius * b.cos());
        let major = bank.abs() == 30.0 || bank.abs() == 60.0;
        put(buf, tx, ty, if major { '┼' } else { '·' }, LINE, major);
    }
    // Fixed apex marker at zero bank.
    put(buf, 0.0, radius, '▽', LINE, true);
    // The moving pointer, riding just inside the scale.
    let pr = radius - 2.5;
    put(buf, -pr * sin_r, pr * cos_r, '▲', AIRCRAFT, true);

    // --- Pass 4: the fixed miniature aircraft ----------------------------
    let wing = Style::default().fg(AIRCRAFT).add_modifier(Modifier::BOLD);
    let row = cy.round() as u16;
    let cxi = cx.round() as i32;
    for d in 4..=9 {
        for side in [-1, 1] {
            let col = cxi + side * d;
            if col > inner.x as i32 && col < (inner.x + inner.width - 1) as i32 {
                buf[(col as u16, row)].set_char('━').set_style(wing);
            }
        }
    }
    buf[(cxi as u16, row)].set_char('●').set_style(wing);
}

fn draw_panel(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(" DATA ");
    let label = Style::default().fg(Color::DarkGray);
    let val = Style::default().fg(Color::White).add_modifier(Modifier::BOLD);
    let accent = Style::default().fg(AIRCRAFT).add_modifier(Modifier::BOLD);

    let att = app.display;
    let mut lines = vec![
        Line::from(vec![Span::styled("PITCH ", label), Span::styled(fmt_deg(att.pitch_deg), accent)]),
        Line::from(vec![Span::styled("ROLL  ", label), Span::styled(fmt_deg(att.roll_deg), accent)]),
        Line::default(),
        Line::from(vec![Span::styled("mode   ", label), Span::styled(app.mode_label(), val)]),
        Line::from(vec![Span::styled("sensor ", label), Span::styled(app.sensor_label(), val)]),
        Line::from(vec![Span::styled("hold   ", label), Span::styled(app.orientation.label(), val)]),
        Line::from(vec![
            Span::styled("smooth ", label),
            Span::styled(format!("α {:.2}", app.filter_alpha), val),
        ]),
        Line::from(vec![
            Span::styled("zeroed ", label),
            Span::styled(if app.cal.is_active() { "yes" } else { "no" }, val),
        ]),
    ];

    lines.push(Line::default());
    lines.push(Line::from(Span::styled("raw x/y/z", label)));
    for (axis, v) in ["x", "y", "z"].iter().zip(app.raw.iter()) {
        lines.push(Line::from(vec![
            Span::styled(format!("  {axis} "), label),
            Span::styled(format!("{v:+8.3}"), val),
        ]));
    }

    lines.push(Line::default());
    for (key, what) in [
        ("q", "quit"),
        ("c/r", "zero / un-zero"),
        ("d", "demo on/off"),
        ("o", "rotate hold"),
        ("-/+", "smoothing"),
        ("spc", "pause"),
        ("←↑↓→", "fly (demo)"),
        ("a", "animate (demo)"),
    ] {
        lines.push(Line::from(vec![
            Span::styled(format!("{key:>5} "), accent),
            Span::styled(what, label),
        ]));
    }

    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_status(f: &mut Frame, area: Rect, app: &App) {
    let (msg, color) = if app.paused {
        ("PAUSED — space to resume".to_string(), Color::Yellow)
    } else {
        (app.status.clone(), Color::DarkGray)
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(format!(" {msg}"), Style::default().fg(color)))),
        area,
    );
}

fn fmt_deg(v: f64) -> String {
    format!("{v:+7.1}°")
}

/// Render one frame into an off-screen buffer — used by tests to prove the
/// drawing code works without a real terminal. Characters only, no colors.
#[cfg(test)]
pub fn snapshot(width: u16, height: u16, app: &App) -> String {
    let buf = render_to_buffer(width, height, app);
    let mut out = String::new();
    for row in 0..buf.area.height {
        for col in 0..buf.area.width {
            out.push_str(buf[(col, row)].symbol());
        }
        out.push('\n');
    }
    out
}

/// Like `snapshot`, but with full ANSI colors — what `--snapshot` prints.
/// Pipe-friendly proof of what the instrument looks like.
pub fn snapshot_ansi(width: u16, height: u16, app: &App) -> String {
    let buf = render_to_buffer(width, height, app);
    let mut out = String::new();
    for row in 0..buf.area.height {
        for col in 0..buf.area.width {
            let cell = &buf[(col, row)];
            let mut codes: Vec<String> = vec!["0".into()];
            if cell.style().add_modifier.contains(Modifier::BOLD) {
                codes.push("1".into());
            }
            codes.push(color_code(cell.fg, false));
            codes.push(color_code(cell.bg, true));
            out.push_str(&format!("\x1b[{}m{}", codes.join(";"), cell.symbol()));
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

fn color_code(c: Color, bg: bool) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", if bg { 48 } else { 38 }),
        Color::White => (if bg { 107 } else { 97 }).to_string(),
        Color::Yellow => (if bg { 103 } else { 93 }).to_string(),
        Color::DarkGray => (if bg { 100 } else { 90 }).to_string(),
        _ => (if bg { 49 } else { 39 }).to_string(), // terminal default
    }
}

fn render_to_buffer(width: u16, height: u16, app: &App) -> Buffer {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    term.draw(|f| draw(f, app)).expect("draw");
    term.backend().buffer().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mode;
    use crate::attitude::{Attitude, Calibration};

    fn test_app(pitch: f64, roll: f64) -> App {
        App {
            display: Attitude::new(pitch, roll),
            raw: [0.0, 9.81, 0.0],
            mode: Mode::Demo,
            sensor_kind: crate::sensor::SensorKind::Accelerometer,
            orientation: crate::sensor::Orientation::Portrait,
            filter_alpha: 0.25,
            cal: Calibration::default(),
            paused: false,
            status: "test".into(),
        }
    }

    #[test]
    fn renders_level_attitude() {
        let s = snapshot(80, 24, &test_app(0.0, 0.0));
        assert!(s.contains('━'), "aircraft wings missing");
        assert!(s.contains('▲'), "bank pointer missing");
        assert!(s.contains("10"), "pitch ladder labels missing");
    }

    #[test]
    fn renders_extreme_attitudes_without_panic() {
        for (p, r) in [(89.0, 0.0), (-89.0, 179.0), (0.0, -90.0), (45.0, -135.0)] {
            let _ = snapshot(72, 20, &test_app(p, r));
        }
    }

    #[test]
    fn renders_tiny_terminal_without_panic() {
        let _ = snapshot(20, 6, &test_app(5.0, 5.0));
    }
}
