//! Drawing the rows of signal: live or a recording's window.

use super::*;

/// Straight-alpha sRGB pixels drawn a column at a time: a trace of
/// thousands of samples is one span per column (the scope's way), which a
/// path rasteriser would take a hundred times longer over.
pub(super) struct Canvas {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) px: Vec<u8>,
}

impl Canvas {
    pub(super) fn new(w: u32, h: u32) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![0; (w * h * 4) as usize],
        }
    }

    /// `c` over pixel `(x, y)` at coverage `a`.
    pub(super) fn blend(&mut self, x: i64, y: i64, c: [f32; 4], a: f32) {
        if x < 0 || y < 0 || x >= i64::from(self.w) || y >= i64::from(self.h) || a <= 0.0 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let p = &mut self.px[i..i + 4];
        // (most often nothing there yet, or covered fully: no mixing)
        if p[3] == 0 || a >= 1.0 {
            for k in 0..3 {
                p[k] = (c[k] * 255.0) as u8;
            }
            p[3] = p[3].max((a * 255.0) as u8);
            return;
        }
        let ea = f32::from(p[3]) / 255.0;
        let oa = a + ea * (1.0 - a);
        for k in 0..3 {
            let v = (c[k] * a + f32::from(p[k]) / 255.0 * ea * (1.0 - a)) / oa;
            p[k] = (v * 255.0).round() as u8;
        }
        p[3] = (oa * 255.0).round() as u8;
    }

    /// Column `x` covered from `y0` to `y1` (either order), its ends partly.
    pub(super) fn span(&mut self, x: i64, y0: f32, y1: f32, c: [f32; 4]) {
        let (lo, hi) = (y0.min(y1) - 0.7, y0.max(y1) + 0.7);
        for y in lo.floor() as i64..=hi.ceil() as i64 {
            let cover = ((y as f32 + 1.0).min(hi) - (y as f32).max(lo)).clamp(0.0, 1.0);
            self.blend(x, y, c, cover);
            self.blend(x + 1, y, c, cover * 0.35);
        }
    }

    /// The line through `pts` (left to right), a column at a time.
    pub(super) fn plot(&mut self, pts: &[Vector2], c: [f32; 4]) {
        let (Some(first), Some(end)) = (pts.first(), pts.last()) else {
            return;
        };
        let mut seg = 0;
        let mut last = first.y;
        for x in first.x.ceil() as i64..=(end.x.floor() as i64).min(i64::from(self.w) - 1) {
            while seg + 2 < pts.len() && pts[seg + 1].x < x as f32 {
                seg += 1;
            }
            let (a, b) = (pts[seg], pts[(seg + 1).min(pts.len() - 1)]);
            let f = if b.x > a.x {
                ((x as f32 - a.x) / (b.x - a.x)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let y = a.y + (b.y - a.y) * f;
            self.span(x, last, y, c);
            last = y;
        }
    }

    /// A bar with corners of radius `r`, its edges smoothed.
    pub(super) fn bar(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: [f32; 4]) {
        let r = r.min(w / 2.0).min(h / 2.0);
        let (cx, cy, hx, hy) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
        for py in y.floor() as i64..=(y + h).ceil() as i64 {
            for px in x.floor() as i64..=(x + w).ceil() as i64 {
                // (the distance out of the rounded box from the pixel's centre)
                let (dx, dy) = (((px as f32 + 0.5) - cx).abs() - hx, ((py as f32 + 0.5) - cy).abs() - hy);
                let out = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                self.blend(px, py, c, (0.5 - out).clamp(0.0, 1.0));
            }
        }
    }

    /// Column `x` from row `y0` to `y1` (not taking it).
    pub(super) fn vline(&mut self, x: i64, (y0, y1): (i64, i64), c: [f32; 4], a: f32) {
        for y in y0.max(0)..y1.min(i64::from(self.h)) {
            self.blend(x, y, c, a);
        }
    }

    pub(super) fn hline(&mut self, y: i64, c: [f32; 4], a: f32) {
        for x in 0..i64::from(self.w) {
            self.blend(x, y, c, a);
        }
    }
}

/// The pictures' size: traces and spectra `W` wide, bands `BW`, `ROW` a
/// channel (drawn at twice the size shown).
pub(super) const W: u32 = 1200;
pub(super) const BW: u32 = 320;
pub(super) const ROW: u32 = 120;
/// The tallest picture the screen shows: threers-ui keeps images in one
/// atlas this many pixels high, and draws none taller (a 40-row montage
/// at `ROW` would be blank).
pub(super) const TALLEST: u32 = 4096;

/// One frame's pictures, and each channel's band shares.
pub(super) struct Frame {
    pub(super) traces: Vec<u8>,
    pub(super) spectra: Vec<u8>,
    pub(super) bands: Vec<u8>,
    pub(super) height: u32,
    pub(super) shares: Vec<[f64; 5]>,
}

/// The pictures: traces and spectra `w` wide, bands `bw`, `row` a channel.
/// Rows `row` high at most, lower if so many that the pictures would be
/// taller than `tallest`.
pub(super) fn draw(o: &Options, w: u32, bw: u32, row: u32, tallest: u32) -> Option<Frame> {
    draw_from(feed(), o, w, bw, row, tallest)
}

/// [`draw`], of feed `f`.
pub(super) fn draw_from(f: &Feed, o: &Options, w: u32, bw: u32, row: u32, tallest: u32) -> Option<Frame> {
    let r = f.ring.lock().ok()?;
    let replay = f.replay.lock().ok().and_then(|r| r.clone());
    let beside = f.beside.lock().ok();
    let side_by_side = replay.as_ref().is_some_and(|r| r.beside.is_some());
    let (rows, first_beside) = rows_of(&r, beside.as_deref(), side_by_side);
    if rows.is_empty() {
        return None;
    }
    let row = row.min(tallest / rows.len() as u32).max(1);
    // Each mark in the window, a line down the traces where it was (the
    // newest sample being now); a recording's, its labels in the window,
    // measured from its end as a live mark is from now, over its own rows.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let ago = |r: &Replay, rows| -> Vec<(f64, Rows)> {
        (r.labels.iter())
            .map(|(at, _)| (r.at + f64::from(o.seconds) - at, rows))
            .collect()
    };
    let lines: Vec<(f64, Rows)> = match &replay {
        Some(r) => (ago(r, Rows::First).into_iter())
            .chain(r.beside.iter().flat_map(|b| ago(b, Rows::Beside)))
            .collect(),
        None => (f.marks.lock())
            .map(|m| m.iter().map(|m| (now - m.at, Rows::All)).collect())
            .unwrap_or_default(),
    };
    paint(o, (w, bw, row), &rows, first_beside, &lines)
}

/// Each row's samples and rate: `r`'s channels, then (side by side) the
/// second recording's (`beside`) under them, even if the first has none;
/// and where the second's begin.
pub(super) fn rows_of<'a>(r: &'a Ring, beside: Option<&'a Ring>, side_by_side: bool) -> (Vec<Row<'a>>, usize) {
    let mut rows: Vec<Row> = (r.shown.iter()).filter(|_| r.rate > 0.0).map(|c| r.row(c)).collect();
    let first_beside = rows.len();
    if side_by_side && let Some(b) = beside.filter(|b| b.rate > 0.0) {
        rows.extend(b.shown.iter().map(|c| b.row(c)));
    }
    (rows, first_beside)
}

/// A row's samples, their rate, and (a recording's) the seconds into the
/// window they begin and how many a second came by the clock (drawn so).
pub(super) type Row<'a> = (&'a VecDeque<f32>, f64, Option<(f64, f64)>);

/// Which rows a line is drawn down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Rows {
    All,
    /// The recording's, side by side.
    First,
    /// The one beside it's.
    Beside,
}

/// The pictures of `rows` (each its samples and rate; from
/// `first_beside` on, a second recording's), `lines` seconds back from the
/// window's end.
pub(super) fn paint(
    o: &Options,
    (w, bw, row): (u32, u32, u32),
    rows: &[Row],
    first_beside: usize,
    lines: &[(f64, Rows)],
) -> Option<Frame> {
    let n = rows.len() as u32;
    let h = row * n;
    let ink = widgets::color::ACCENT_TEXT();
    let muted = widgets::color::MUTED();
    let mut traces = Canvas::new(w, h);
    let mut spectra = Canvas::new(w, h);
    let mut bands = Canvas::new(bw, h);
    let mut all = vec![];
    for (i, &(ch, rate, lead)) in rows.iter().enumerate() {
        // (a recording's by its clock: its samples as far as they came)
        let across = (lead.map_or(rate, |(_, pace)| pace) * f64::from(o.seconds)).round() as usize;
        let top = i as f32 * row as f32;
        let mid = top + row as f32 / 2.0;
        // (live: the newest; a recording's window: from its start)
        let v: Vec<f32> = match lead {
            None => ch.iter().skip(ch.len().saturating_sub(across)).copied().collect(),
            Some(_) => ch.iter().take(across).copied().collect(),
        };
        if v.len() < 8 {
            all.push([0.0; 5]);
            continue;
        }
        // The trace: fixed µV, or the row's own spread (median-centred);
        // more samples than pixels drawn as each column's low and high.
        let (centre, half) = if o.scale > 0 {
            let c = if o.band {
                0.0
            } else {
                v.iter().sum::<f32>() / v.len() as f32
            };
            (c, o.scale as f32)
        } else {
            // (the median and the 2nd and 98th percentiles, without a sort)
            let mut sorted = v.clone();
            let n = sorted.len();
            let at = |s: &mut Vec<f32>, k: usize| *s.select_nth_unstable_by(k, f32::total_cmp).1;
            let c = at(&mut sorted, n / 2);
            let s = (at(&mut sorted, n * 98 / 100) - at(&mut sorted, n * 2 / 100)).max(1e-3);
            (c, s * 0.6)
        };
        let y_of = |s: f32| (mid - (s - centre) / half * row as f32 * 0.45).clamp(top, top + row as f32);
        // Each column from where the last left off to its own low and high.
        // (live, up to the right edge; a recording's from where its
        // samples begin, as far as they go)
        let (x0, per) = match lead {
            None => {
                let x0 = w as f32 * across.saturating_sub(v.len()) as f32 / across.max(1) as f32;
                (x0, (w as f32 - x0) / v.len() as f32)
            }
            Some((lead, _)) => (
                (f64::from(w) * lead / f64::from(o.seconds)) as f32,
                w as f32 / across.max(1) as f32,
            ),
        };
        let x_end = (x0 + per * v.len() as f32).ceil().min(w as f32) as i64;
        let mut last: Option<f32> = None;
        let mut k = 0;
        for x in x0.ceil() as i64..x_end {
            // (the samples up to this column's right edge)
            let until = ((((x + 1) as f32 - x0) / per).ceil().max(0.0) as usize).min(v.len());
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            while k < until {
                let y = y_of(v[k]);
                (lo, hi) = (lo.min(y), hi.max(y));
                k += 1;
            }
            if lo > hi {
                // (fewer samples than columns: between two, a straight line)
                let at = ((x as f32 - x0) / per).clamp(0.0, (v.len() - 1) as f32);
                let (i, f) = (at.floor() as usize, at.fract());
                let next = v[(i + 1).min(v.len() - 1)];
                lo = y_of(v[i] + (next - v[i]) * f);
                hi = lo;
            }
            let (from, to) = match last {
                Some(l) => (l.min(lo), l.max(hi)),
                None => (lo, hi),
            };
            traces.span(x, from, to, ink);
            // (the next column joins on from the last sample drawn)
            last = Some(if k > 0 && hi > lo { y_of(v[k - 1]) } else { lo });
        }
        // The spectrum: the last two seconds, log power, the row's own range.
        let tail = &v[v.len().saturating_sub((rate * 2.0) as usize)..];
        let (power, step) = spectrum(tail, rate);
        let logs: Vec<f64> = power.iter().skip(1).map(|p| p.max(1e-12).log10()).collect();
        let (lo, hi) = logs
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(*p), b.max(*p)));
        let span = (hi - lo).max(1e-3);
        let pts: Vec<Vector2> = (logs.iter().enumerate())
            .map(|(k, p)| {
                Vector2::new(
                    w as f32 * ((k + 1) as f64 * step / TOP_HZ) as f32,
                    top + row as f32 * (0.92 - 0.8 * ((p - lo) / span) as f32),
                )
            })
            .collect();
        spectra.plot(&pts, ink);
        // The bands: one bar, each band's share, a gap between.
        let share = shares(&power, step);
        let (bar_h, gap) = (row as f32 * 0.34, 2.0);
        let mut x = 0.0;
        for (b, s) in share.iter().enumerate() {
            let width = (bw as f32 * *s as f32 - gap).max(0.0);
            if width > 0.5 {
                bands.bar(x, mid - bar_h / 2.0, width, bar_h, 4.0, widgets::color::RAMP(b));
            }
            x += bw as f32 * *s as f32;
        }
        all.push(share);
    }
    let accent = widgets::color::ACCENT_TEXT();
    let split = i64::from(first_beside as u32 * row);
    for &(ago, which) in lines {
        let rows = match which {
            Rows::All => (0, i64::from(h)),
            Rows::First => (0, split),
            Rows::Beside => (split, i64::from(h)),
        };
        if (0.0..f64::from(o.seconds)).contains(&ago) {
            let x = (f64::from(w) * (1.0 - ago / f64::from(o.seconds))) as i64;
            // (wide enough to stay a line once the picture is shown smaller)
            for (dx, a) in [(-2, 0.4), (-1, 1.0), (0, 1.0), (1, 1.0), (2, 0.4)] {
                traces.vline(x + dx, rows, accent, a);
            }
        }
    }
    // Row dividers (between the two recordings, a stronger one); the
    // bands' edges on the spectra.
    for i in 1..n {
        let y = i64::from(i * row);
        let (a, thick) = if i as usize == first_beside { (1.0, 3) } else { (0.6, 1) };
        for dy in 0..thick {
            traces.hline(y + dy - thick / 2, muted, a);
            spectra.hline(y + dy - thick / 2, muted, a);
            bands.hline(y + dy - thick / 2, muted, a);
        }
    }
    for (_, lo, _) in &BANDS[1..] {
        spectra.vline((w as f64 * lo / TOP_HZ) as i64, (0, i64::from(h)), muted, 0.5);
    }
    Some(Frame {
        traces: traces.px,
        spectra: spectra.px,
        bands: bands.px,
        height: h,
        shares: all,
    })
}

pub(super) fn quality_colour(q: &str) -> [f32; 4] {
    match q {
        "good" => widgets::color::GOOD(),
        "fair" => widgets::color::WARN(),
        "poor" => widgets::color::BAD(),
        _ => widgets::color::MUTED(),
    }
}
