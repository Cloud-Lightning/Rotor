//! GPUI scope. The ring and history cursor are shared across the workspace.
//! Only the visible paths belong to individual plots.
use crate::{Channel, Rotor, ink, muted};
use gpui_kit::*;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

const CAP: usize = 16_384;
const DEFAULT_POINTS: usize = 1200;
const N: usize = 32;
type Row = [f32; N];

#[derive(Default, Clone)]
struct History {
    rows: VecDeque<Row>,
    count: u64,
}

#[derive(Clone, Copy)]
struct View {
    points: usize,
    // 1-based number of the rightmost sample. None follows incoming frames.
    anchor: Option<u64>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            points: DEFAULT_POINTS,
            anchor: None,
        }
    }
}

impl View {
    fn range(self, data: &History) -> (u64, usize) {
        let len = self.points.min(data.rows.len());
        let first_end = data.count - (data.rows.len() - len) as u64;
        (
            self.anchor
                .unwrap_or(data.count)
                .clamp(first_end, data.count),
            len,
        )
    }

    fn seek(&mut self, end: u64, data: &History) {
        self.anchor = Some(end);
        let (end, _) = self.range(data);
        self.anchor = (end < data.count).then_some(end);
    }

    fn zoom(&mut self, delta: f32, ratio: f32, data: &History) {
        let (end, len) = self.range(data);
        let scale = 0.8_f32.powf((delta / 48.).clamp(-3., 3.));
        self.points = ((self.points as f32 * scale).round() as usize).clamp(50, CAP);
        // When already browsing history keep the sample under the pointer fixed.
        if self.anchor.is_some() {
            let change = self.points.min(data.rows.len()) as f32 - len as f32;
            self.seek(
                end.saturating_add_signed(((1. - ratio) * change).round() as i64),
                data,
            );
        }
    }
}

struct Drag {
    id: usize,
    x: f32,
    end: u64,
    samples_per_px: f32,
}

#[derive(Default)]
pub struct Scope {
    live: Rc<RefCell<History>>,
    frozen: Option<Rc<RefCell<History>>>,
    view: View,
    drag: Option<Drag>,
    hover: Option<usize>,
    panels: RefCell<HashMap<usize, Rc<RefCell<Panel>>>>,
}

impl Scope {
    pub fn push(&mut self, values: &[f32]) {
        if values.is_empty() {
            return;
        }
        let mut data = self.live.borrow_mut();
        let mut row = [f32::NAN; N];
        let n = values.len().min(N);
        row[..n].copy_from_slice(&values[..n]);
        if data.rows.len() == CAP {
            data.rows.pop_front();
        }
        data.rows.push_back(row);
        data.count += 1;
    }

    pub fn freeze(&mut self, paused: bool) {
        if paused == self.frozen.is_some() {
            return;
        }
        // Copy once per pause. The receiver keeps appending to the live ring.
        self.frozen = paused.then(|| Rc::new(RefCell::new(self.live.borrow().clone())));
        self.drag = None;
        if !paused {
            self.view.anchor = None;
        }
    }

    pub fn count(&self) -> u64 {
        self.live.borrow().count
    }

    pub fn clear(&mut self) {
        *self.live.borrow_mut() = History::default();
        if let Some(frozen) = &self.frozen {
            *frozen.borrow_mut() = History::default();
        }
        self.panels.get_mut().clear();
        self.reset_view();
    }

    pub fn reset_view(&mut self) {
        self.view = View::default();
        self.drag = None;
    }

    fn displayed(&self) -> &Rc<RefCell<History>> {
        self.frozen.as_ref().unwrap_or(&self.live)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        id: usize,
        mask: u32,
        channels: &[Channel],
        dark: bool,
        line_width: f32,
        decimals: usize,
        table: bool,
        cx: &mut Context<Rotor>,
    ) -> AnyElement {
        let signals: Vec<Signal> = channels
            .iter()
            .take(N)
            .enumerate()
            .filter(|(i, _)| mask & (1u32 << i) != 0)
            .map(|(i, ch)| Signal {
                i,
                name: if ch.name.is_empty() {
                    format!("CH{}", i + 1)
                } else {
                    ch.name.replace(['\n', '\r'], " ")
                },
                color: rgb(ch.color).into(),
            })
            .collect();
        let decimals = decimals.min(9);
        let history = self.displayed().clone();
        let view = self.view;
        if table {
            let data = history.borrow();
            let (end, len) = view.range(&data);
            let last =
                (len > 0).then(|| &data.rows[data.rows.len() - 1 - (data.count - end) as usize]);
            return values(id, &signals, last, decimals, dark);
        }
        let panel = {
            let mut panels = self.panels.borrow_mut();
            // The workspace has at most six tiles. Discard stale IDs after tile churn.
            if panels.len() >= 12 && !panels.contains_key(&id) {
                panels.clear();
            }
            panels.entry(id).or_default().clone()
        };
        let hover = self.hover == Some(id);
        let drag_panel = panel.clone();
        let zoom_panel = panel.clone();
        div()
            .id(("scope", id))
            .size_full()
            .overflow_hidden()
            .cursor(CursorStyle::Crosshair)
            .on_hover(cx.listener(move |app, over: &bool, _, cx| {
                if *over {
                    app.scope.hover = Some(id);
                } else if app.scope.hover == Some(id) {
                    app.scope.hover = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|app, _, _, cx| {
                    app.scope.reset_view();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, _, _| {
                    let scope = &mut app.scope;
                    let (end, len) = scope.view.range(&scope.displayed().borrow());
                    scope.drag = Some(Drag {
                        id,
                        end,
                        x: ev.position.x.into(),
                        samples_per_px: len.saturating_sub(1) as f32
                            / drag_panel.borrow().area.w.max(1.),
                    });
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, _, _, _| {
                    app.scope.drag = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|app, _, _, _| {
                    app.scope.drag = None;
                }),
            )
            .on_mouse_move(cx.listener(move |app, ev: &MouseMoveEvent, _, cx| {
                let s = &mut app.scope;
                s.hover = Some(id);
                if ev.dragging()
                    && let Some(d) = s.drag.as_ref().filter(|d| d.id == id)
                {
                    let shift =
                        ((d.x - f32::from(ev.position.x)) * d.samples_per_px).round() as i64;
                    let end = d.end.saturating_add_signed(shift);
                    let history = s.displayed().clone();
                    s.view.seek(end, &history.borrow());
                }
                cx.notify();
            }))
            .on_scroll(cx.listener(move |app, ev: &ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(16.)).y);
                if dy == 0. {
                    return;
                }
                let area = zoom_panel.borrow().area;
                let ratio = ((f32::from(ev.position.x) - area.x) / area.w.max(1.)).clamp(0., 1.);
                let s = &mut app.scope;
                let data = s.displayed().clone();
                s.view.zoom(dy, ratio, &data.borrow());
                s.drag = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let history = history.borrow();
                        let (end, len) = view.range(&history);
                        let key = Key {
                            bounds,
                            end,
                            len,
                            mask: signals.iter().fold(0, |m, s| m | (1u32 << s.i)),
                            stroke: if line_width.is_finite() {
                                line_width.clamp(0.5, 8.)
                            } else {
                                1.25
                            },
                            scale: window.scale_factor(),
                        };
                        let first = history.rows.len() - (history.count - end) as usize - len;
                        let mut panel = panel.borrow_mut();
                        if panel.key != Some(key) {
                            panel.prepare(key, &history.rows, first, &signals);
                        }
                        panel.paint(&signals, dark, window, cx);
                        if hover && len > 0 && !panel.paths.is_empty() {
                            panel.probe(&signals, &history.rows, first, decimals, window, cx);
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

struct Signal {
    i: usize,
    name: String,
    color: Hsla,
}

fn number(v: f32, decimals: usize) -> String {
    if !v.is_finite() {
        "—".into()
    } else if v.abs() >= 1e8 {
        format!("{v:.decimals$e}")
    } else {
        format!("{v:.decimals$}")
    }
}

fn values(
    id: usize,
    signals: &[Signal],
    last: Option<&Row>,
    decimals: usize,
    dark: bool,
) -> AnyElement {
    if signals.is_empty() {
        return div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(muted(dark))
            .text_size(px(13.))
            .child("暂无可见通道")
            .into_any_element();
    }
    div()
        .id(("scope-values", id))
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .children(signals.iter().map(|s| {
                    let value = number(last.map_or(f32::NAN, |r| r[s.i]), decimals);
                    let font = (206. / value.len().max(1) as f32).clamp(13., 25.);
                    div()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .flex_basis(px(145.))
                        .flex_grow_1()
                        .h(px(66.))
                        .px(px(12.))
                        .gap(px(3.))
                        .overflow_hidden()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(muted(dark))
                                .child(s.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(font))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(s.color)
                                .child(value),
                        )
                })),
        )
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq)]
struct Key {
    bounds: Bounds<Pixels>,
    end: u64,
    len: usize,
    mask: u32,
    stroke: f32,
    scale: f32,
}

#[derive(Default, Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Default)]
struct Panel {
    key: Option<Key>,
    area: Area,
    low: f64,
    high: f64,
    step: f64,
    paths: Vec<(usize, Path)>,
    scratch: Vec<(usize, f32)>,
}

fn nice(span: f64) -> f64 {
    let power = 10f64.powf(span.log10().floor());
    [1., 2., 2.5, 5., 10.]
        .into_iter()
        .map(|n| n * power)
        .find(|&n| n >= span)
        .unwrap_or(power * 10.)
}

// One bucket per display pixel. Keep first/last points of every contiguous run,
// plus both extrema at their true sample positions, in acquisition order.
fn envelope(
    rows: &VecDeque<Row>,
    first: usize,
    len: usize,
    ch: usize,
    pixels: usize,
    out: &mut Vec<(usize, f32)>,
) {
    let value = |i: usize| rows[first + i][ch];
    let mut i = 0;
    while i < len {
        if !value(i).is_finite() {
            if i > 0 && value(i - 1).is_finite() {
                out.push((i, f32::NAN));
            }
            i += 1;
            continue;
        }
        let start = i;
        let end = if len <= pixels {
            i + 1
        } else {
            let bin = i * pixels / len;
            ((bin + 1) * len).div_ceil(pixels)
        };
        let (mut lo, mut hi) = (start, start);
        i += 1;
        while i < end && value(i).is_finite() {
            if value(i) < value(lo) {
                lo = i;
            }
            if value(i) > value(hi) {
                hi = i;
            }
            i += 1;
        }
        let (a, b) = (lo.min(hi), lo.max(hi));
        if a != start && (start == 0 || !value(start - 1).is_finite()) {
            out.push((start, value(start)));
        }
        out.push((a, value(a)));
        if b != a {
            out.push((b, value(b)));
        }
        if b != i - 1 && (i == len || !value(i).is_finite()) {
            out.push((i - 1, value(i - 1)));
        }
    }
}
fn pos(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(pos(x, y), size(px(w), px(h)))
}

fn label(window: &Window, text: String, font_size: f32, color: Hsla) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.into(), px(font_size), &[run], None)
}

fn draw(line: &ShapedLine, x: f32, y: f32, window: &mut Window, cx: &mut App) {
    let _ = line.paint(pos(x, y - 8.), px(16.), TextAlign::Left, None, window, cx);
}

fn tick(v: f64, step: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    if !(0.001..100_000.).contains(&v.abs()) {
        return format!("{v:.2e}");
    }
    let digits = (1. - step.log10().floor()).clamp(0., 7.) as usize;
    let s = format!("{v:.digits$}");
    if digits > 0 {
        s.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        s
    }
}

impl Panel {
    fn y(&self, v: f64) -> f32 {
        self.area.y + self.area.h * ((self.high - v) / (self.high - self.low)) as f32
    }

    fn prepare(&mut self, key: Key, rows: &VecDeque<Row>, first: usize, signals: &[Signal]) {
        let b = key.bounds;
        let a = Area {
            x: f32::from(b.origin.x) + 63.,
            y: f32::from(b.origin.y) + 30.,
            w: f32::from(b.size.width) - 87.,
            h: f32::from(b.size.height) - 57.,
        };
        self.key = Some(key);
        self.area = a;
        self.paths.clear();
        if a.w < 20. || a.h < 20. {
            return;
        }
        let pixels = (a.w * key.scale).ceil().max(1.) as usize;
        self.scratch.clear();
        let mut ends = [0usize; N];
        for (idx, s) in signals.iter().enumerate() {
            envelope(rows, first, key.len, s.i, pixels, &mut self.scratch);
            ends[idx] = self.scratch.len();
        }
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for &(_, v) in &self.scratch {
            low = low.min(v as f64);
            high = high.max(v as f64);
        }
        if self.scratch.is_empty() {
            low = -1.;
            high = 1.;
        } else {
            let pad = if high == low {
                (low.abs() * 0.05).max(1.)
            } else {
                (high - low) * 0.06
            };
            low -= pad;
            high += pad;
        }
        self.step = nice((high - low) / (a.h / 46.).floor().clamp(1., 9.) as f64);
        self.low = (low / self.step).floor() * self.step;
        self.high = (high / self.step).ceil() * self.step;
        let dx = a.w / key.len.saturating_sub(1).max(1) as f32;
        let mut begin = 0;
        for (idx, &end) in ends[..signals.len()].iter().enumerate() {
            let samples = &self.scratch[begin..end];
            begin = end;
            if samples.is_empty() {
                continue;
            }
            let mut builder =
                PathBuilder::stroke(px(key.stroke)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: key.stroke,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
            for run in samples.split(|(_, v)| !v.is_finite()) {
                if let Some(&(i, v)) = run.first() {
                    let x = a.x + dx * i as f32;
                    let y = self.y(v as f64);
                    builder.move_to(pos(x, y));
                    if run.len() == 1 {
                        builder.line_to(pos(x + 0.5, y));
                    }
                    for &(i, v) in &run[1..] {
                        builder.line_to(pos(a.x + dx * i as f32, self.y(v as f64)));
                    }
                }
            }
            if let Ok(path) = builder.build() {
                self.paths.push((idx, path));
            }
        }
    }

    fn paint(&self, signals: &[Signal], dark: bool, window: &mut Window, cx: &mut App) {
        let a = self.area;
        if a.w < 20. || a.h < 20. {
            return;
        }
        let Some(key) = self.key else { return; };
        let color = muted(dark);
        let grid = color.opacity(if dark { 0.23 } else { 0.16 });
        let thin = 1. / key.scale;
        let mut x = a.x;
        let legend_y = a.y - 19.;
        for (idx, s) in signals.iter().enumerate() {
            let name = label(window, s.name.chars().take(20).collect(), 12., ink(dark));
            let w = f32::from(name.width());
            if x + w + 34. > a.x + a.w {
                let rest = label(window, format!("+{}", signals.len() - idx), 12., color);
                draw(&rest, x, legend_y, window, cx);
                break;
            }
            window
                .paint_quad(fill(rect(x, legend_y - 1.5, 13., 3.), s.color).corner_radii(px(1.5)));
            draw(&name, x + 18., legend_y, window, cx);
            x += w + 33.;
        }
        let first = (self.low / self.step).round() as i64;
        let last = (self.high / self.step).round() as i64;
        let mut prev_y = f32::INFINITY;
        for i in first..=last {
            let value = i as f64 * self.step;
            let y = self.y(value);
            let stroke = if i == 0 { color.opacity(0.40) } else { grid };
            window.paint_quad(fill(rect(a.x, y, a.w, thin), stroke));
            if prev_y - y >= 15. {
                let text = label(window, tick(value, self.step), 11., color);
                draw(&text, a.x - 8. - f32::from(text.width()), y, window, cx);
                prev_y = y;
            }
        }
        let len = if key.len == 0 {
            DEFAULT_POINTS
        } else {
            key.len
        };
        let start = if key.len == 0 {
            1
        } else {
            key.end - key.len as u64 + 1
        };
        let gap = nice(len as f64 / (a.w / 84.).floor().max(1.) as f64)
            .ceil()
            .max(1.) as u64;
        let dx = a.w / len.saturating_sub(1).max(1) as f32;
        for n in (start.div_ceil(gap) * gap..start + len as u64).step_by(gap as usize) {
            let x = a.x + (n - start) as f32 * dx;
            window.paint_quad(fill(rect(x, a.y, thin, a.h), grid));
            let text = label(window, n.to_string(), 11., color);
            let w = f32::from(text.width());
            draw(
                &text,
                (x - w / 2.).min(a.x + a.w + 20. - w),
                a.y + a.h + 14.,
                window,
                cx,
            );
        }
        if self.paths.is_empty() {
            let prompt = if signals.is_empty() {
                "暂无可见通道"
            } else if key.len == 0 {
                "等待采样数据"
            } else {
                "窗口内无有效数据"
            };
            let line = label(window, prompt.into(), 13., color);
            draw(
                &line,
                a.x + (a.w - f32::from(line.width())) / 2.,
                a.y + a.h / 2.,
                window,
                cx,
            );
        }
        for (idx, path) in &self.paths {
            // gpui::Path is Arc-backed. A pointer move reuses the previous contours.
            window.paint_path(path.clone(), signals[*idx].color);
        }
    }

    fn probe(
        &self,
        signals: &[Signal],
        rows: &VecDeque<Row>,
        first: usize,
        decimals: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(key) = self.key else { return; };
        if key.len == 0 {
            return;
        }
        let a = self.area;
        let p = window.mouse_position();
        if !rect(a.x, a.y, a.w, a.h).contains(&p) {
            return;
        }
        let t = (f32::from(p.x) - a.x) / a.w;
        let k = ((key.len - 1) as f32 * t).round() as usize;
        let Some(row) = rows.get(first + k) else {
            return;
        };
        let Some(s) = signals
            .iter()
            .filter(|s| row.get(s.i).is_some_and(|v| v.is_finite()))
            .min_by(|l, r| {
                let dist = |s: &Signal| (self.y(row[s.i] as f64) - f32::from(p.y)).abs();
                dist(l).total_cmp(&dist(r))
            })
        else {
            return;
        };
        let value = row[s.i];
        let x = a.x + a.w * k as f32 / (key.len - 1).max(1) as f32;
        let y = self.y(value as f64);
        window.paint_quad(fill(rect(x, a.y, 1., a.h), s.color.opacity(0.55)));
        window.paint_quad(fill(rect(a.x, y, a.w, 1.), s.color.opacity(0.28)));
        window.paint_quad(fill(rect(x - 4., y - 4., 8., 8.), rgb(0xffffff)).corner_radii(px(4.)));
        window.paint_quad(fill(rect(x - 3., y - 3., 6., 6.), s.color).corner_radii(px(3.)));
        let n = key.end - (key.len - 1 - k) as u64;
        let name: String = s.name.chars().take(16).collect();
        let line = label(
            window,
            format!("{name}    {}    #{n}", number(value, decimals)),
            12.,
            rgb(0xffffff).into(),
        );
        let w = f32::from(line.width()) + 23.;
        let left = if x + w + 12. > a.x + a.w {
            (x - w - 12.).max(a.x - 50.)
        } else {
            x + 12.
        };
        let top = if y - 38. < a.y {
            (y + 10.).min(a.y + a.h - 26.)
        } else {
            y - 38.
        };
        window.paint_quad(fill(rect(left, top, w, 27.), rgba(0x1d293ef5)).corner_radii(px(6.)));
        window.paint_quad(fill(rect(left + 6., top + 7., 3., 13.), s.color).corner_radii(px(1.5)));
        draw(&line, left + 14., top + 13.5, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{CAP, Row, Scope, envelope};

    #[test]
    fn keeps_pulses_in_order_and_breaks_at_dropouts() {
        let mut rows = std::collections::VecDeque::<Row>::from(vec![[0.; 32]; 100]);
        rows[11][0] = 5.;
        rows[12][0] = -4.;
        rows[32][0] = f32::NAN;
        rows[82][0] = -2.;
        rows[85][0] = 4.;
        let mut out = Vec::new();
        envelope(&rows, 0, 100, 0, 2, &mut out);
        let indices: Vec<_> = out.iter().map(|v| v.0).collect();
        assert_eq!(indices, [0, 11, 12, 31, 32, 33, 82, 85, 99]);
        assert!(out[4].1.is_nan());
    }

    #[test]
    fn freeze_survives_ring_wrap_and_history_clamps() {
        let mut scope = Scope::default();
        for i in 0..1400 {
            scope.push(&[i as f32]);
        }
        scope.freeze(true);
        for _ in 0..CAP {
            scope.push(&[7.]);
        }
        assert_eq!(scope.count(), (CAP + 1400) as u64);
        assert_eq!(scope.displayed().borrow().rows[0][0], 0.);
        assert_eq!(scope.live.borrow().rows.len(), CAP);
        scope.freeze(false);
        assert_eq!(scope.displayed().borrow().rows[0][0], 7.);
        assert!(scope.live.borrow().rows[0][31].is_nan());
        scope.view.seek(0, &scope.live.borrow());
        assert_eq!(scope.view.range(&scope.live.borrow()), (2600, 1200));
        scope.clear();
        assert_eq!(scope.count(), 0);
    }
}
