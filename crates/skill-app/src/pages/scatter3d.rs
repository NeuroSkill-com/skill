// SPDX-License-Identifier: GPL-3.0-only
//! Two recordings as clouds in three dimensions, turned by dragging: each
//! point a moment, near ones alike. The dimensions are the three along which
//! both together vary most (principal components of their scores and bands),
//! so the clouds overlap where the brain was doing the same.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::Value;
use threers::ui::input::{Event, Phase};
use threers::ui::{Rgba, Role, Semantics};

use crate::widgets::El;

pub type Point = [f32; 3];

/// A line between two points, in its colour.
pub type Edge = (Point, Point, Rgba);

/// What a picture shows: the clouds (points, colour) and the edges.
type Scene = (Vec<(Vec<Point>, Rgba)>, Vec<Edge>);

/// What each moment is told apart by, as the daemon names it.
const FEATURES: [&str; 13] = [
    "rd",
    "rt",
    "ra",
    "rb",
    "rg",
    "relaxation",
    "engagement",
    "med",
    "cog",
    "drow",
    "mood",
    "pse",
    "hfd",
];
/// The most moments drawn of each.
const MOST: usize = 500;
/// The picture, in pixels (shown at half that).
const SIZE: (u32, u32) = (1400, 660);

/// The moments of a timeseries, thinned to [`MOST`].
fn moments(rows: &[Value]) -> Vec<[f64; FEATURES.len()]> {
    let step = rows.len().div_ceil(MOST).max(1);
    rows.iter()
        .step_by(step)
        .filter_map(|r| {
            let mut out = [0.0; FEATURES.len()];
            for (v, key) in out.iter_mut().zip(FEATURES) {
                *v = r[key].as_f64().filter(|v| v.is_finite())?;
            }
            Some(out)
        })
        .collect()
}

/// Both recordings on the same three axes, within -1 to 1; and how much of
/// what varies those axes hold (0 to 1). `None` with too little to tell.
pub fn project(a: &[Value], b: &[Value]) -> Option<(Vec<Point>, Vec<Point>, f64)> {
    const D: usize = FEATURES.len();
    let (ma, mb) = (moments(a), moments(b));
    let all: Vec<&[f64; D]> = ma.iter().chain(&mb).collect();
    if all.len() < 8 {
        return None;
    }
    let n = all.len() as f64;
    let mean: [f64; D] = std::array::from_fn(|k| all.iter().map(|r| r[k]).sum::<f64>() / n);
    let sd: [f64; D] = std::array::from_fn(|k| (all.iter().map(|r| (r[k] - mean[k]).powi(2)).sum::<f64>() / n).sqrt());
    let std = |r: &[f64; D]| -> [f64; D] {
        std::array::from_fn(|k| if sd[k] > 1e-9 { (r[k] - mean[k]) / sd[k] } else { 0.0 })
    };
    let mut cov = [[0.0; D]; D];
    for r in &all {
        let z = std(r);
        for i in 0..D {
            for j in 0..D {
                cov[i][j] += z[i] * z[j] / n;
            }
        }
    }
    let total: f64 = (0..D).map(|k| cov[k][k]).sum();
    if total <= 1e-9 {
        return None;
    }
    // The three directions of most variance, one after another (power
    // iteration, what each explains taken out before the next).
    let mut axes = [[0.0; D]; 3];
    let mut held = 0.0;
    for (n, axis) in axes.iter_mut().enumerate() {
        let mut v: [f64; D] = std::array::from_fn(|k| 1.0 + ((k + n) % 5) as f64 * 0.1);
        let mut value = 0.0;
        for _ in 0..200 {
            let w: [f64; D] = std::array::from_fn(|i| (0..D).map(|j| cov[i][j] * v[j]).sum());
            value = w.iter().map(|x| x * x).sum::<f64>().sqrt();
            if value < 1e-12 {
                break;
            }
            v = w.map(|x| x / value);
        }
        if value < 1e-12 {
            continue;
        }
        held += value;
        for i in 0..D {
            for j in 0..D {
                cov[i][j] -= value * v[i] * v[j];
            }
        }
        *axis = v;
    }
    let place = |r: &[f64; D]| -> Point {
        let z = std(r);
        axes.map(|axis| axis.iter().zip(z).map(|(a, z)| a * z).sum::<f64>() as f32)
    };
    let mut pa: Vec<Point> = ma.iter().map(place).collect();
    let mut pb: Vec<Point> = mb.iter().map(place).collect();
    // (a stray moment does not squeeze the rest)
    let mut reach: Vec<f32> = pa.iter().chain(&pb).flatten().map(|v| v.abs()).collect();
    reach.sort_by(f32::total_cmp);
    let most = reach[(reach.len() - 1) * 98 / 100].max(1e-6);
    for p in pa.iter_mut().chain(&mut pb) {
        *p = p.map(|v| (v / most).clamp(-1.0, 1.0));
    }
    Some((pa, pb, (held / total).clamp(0.0, 1.0)))
}

/// `p` seen turned by `yaw` and tipped by `pitch`: across, down, and depth
/// (nearer is more).
fn seen(p: Point, (yaw, pitch): (f32, f32)) -> Point {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let (x, z) = (p[0] * cy + p[2] * sy, -p[0] * sy + p[2] * cy);
    let (y, z) = (p[1] * cp - z * sp, p[1] * sp + z * cp);
    [x, -y, z]
}

/// Where `p` lands in the picture, seen from `angle`: (x, y) in its pixels,
/// and how near (larger is nearer). The picture's own projection, so what
/// is hovered is what is drawn.
fn on_picture(p: Point, angle: (f32, f32)) -> (f32, f32, f32) {
    let (w, h) = SIZE;
    let scale = h as f32 * 0.43;
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let q = seen(p, angle);
    // (a little perspective)
    let near = 1.0 / (1.0 - q[2] * 0.22);
    (cx + q[0] * scale * near * 1.25, cy + q[1] * scale * near, near)
}

/// The point drawn nearest picture pixel (`x`, `y`), within a few pixels of
/// its dot: (cloud, point). The nearer of two overlapping, as drawn on top.
fn hit(clouds: &[(Vec<Point>, Rgba)], angle: (f32, f32), x: f32, y: f32) -> Option<(usize, usize)> {
    let mut best: Option<((usize, usize), f32, f32)> = None;
    for (ci, (points, _)) in clouds.iter().enumerate() {
        for (pi, p) in points.iter().enumerate() {
            let (px, py, near) = on_picture(*p, angle);
            let reach = 5.5 * near + 4.0;
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            if d > reach {
                continue;
            }
            // (closer to the pointer first; of equals, the nearer one)
            let better = best.is_none_or(|(_, bd, bn)| d < bd - 0.5 || ((d - bd).abs() <= 0.5 && near > bn));
            if better {
                best = Some(((ci, pi), d, near));
            }
        }
    }
    best.map(|b| b.0)
}

/// What a view does when the pointer moves onto a point, or off every one:
/// (cloud, point) as given to it.
pub type OnHover = std::rc::Rc<dyn Fn(&mut crate::shell::Shell, Option<(usize, usize)>)>;

/// The clouds from an angle, painted: the far first, smaller and fainter;
/// `edges` under them, faint dotted lines.
fn paint(clouds: &[(Vec<Point>, Rgba)], edges: &[Edge], angle: (f32, f32), ink: Rgba) -> Vec<u8> {
    let (w, h) = SIZE;
    let mut px = vec![0u8; (w * h * 4) as usize];
    let scale = h as f32 * 0.43;
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let on = |p: Point| {
        // (a little perspective)
        let near = 1.0 / (1.0 - p[2] * 0.22);
        (cx + p[0] * scale * near * 1.25, cy + p[1] * scale * near, near)
    };
    let mut dot = |x: f32, y: f32, r: f32, c: Rgba, alpha: f32| {
        let (x0, x1) = (
            (x - r - 1.0).floor().max(0.0) as u32,
            (x + r + 1.0).ceil().min(w as f32 - 1.0),
        );
        let (y0, y1) = (
            (y - r - 1.0).floor().max(0.0) as u32,
            (y + r + 1.0).ceil().min(h as f32 - 1.0),
        );
        for py in y0..=(y1.max(0.0) as u32) {
            for qx in x0..=(x1.max(0.0) as u32) {
                let d = ((qx as f32 + 0.5 - x).powi(2) + (py as f32 + 0.5 - y).powi(2)).sqrt();
                let a = (r + 0.5 - d).clamp(0.0, 1.0) * alpha;
                if a <= 0.0 {
                    continue;
                }
                let at = ((py * w + qx) * 4) as usize;
                let under = f32::from(px[at + 3]) / 255.0;
                let out = a + under * (1.0 - a);
                for k in 0..3 {
                    let was = f32::from(px[at + k]) / 255.0;
                    let v = (c[k] * a + was * under * (1.0 - a)) / out.max(1e-6);
                    px[at + k] = (v * 255.0).round() as u8;
                }
                px[at + 3] = (out * 255.0).round() as u8;
            }
        }
    };
    // The axes, through the middle.
    for axis in 0..3 {
        for i in -60..=60 {
            let mut p = [0.0; 3];
            p[axis] = i as f32 / 60.0;
            let (x, y, _) = on(seen(p, angle));
            dot(x, y, 1.2, ink, 0.35);
        }
    }
    // The edges, under the points: a dot every 3 px along each.
    for (a, b, c) in edges {
        let (ax, ay, _) = on(seen(*a, angle));
        let (bx, by, _) = on(seen(*b, angle));
        let steps = (((bx - ax).powi(2) + (by - ay).powi(2)).sqrt() / 3.0)
            .ceil()
            .clamp(1.0, 2000.0) as usize;
        for i in 0..=steps {
            let f = i as f32 / steps as f32;
            dot(ax + (bx - ax) * f, ay + (by - ay) * f, 0.9, *c, c[3]);
        }
    }
    let mut all: Vec<(Point, Rgba)> = clouds
        .iter()
        .flat_map(|(points, c)| points.iter().map(|p| (seen(*p, angle), *c)))
        .collect();
    all.sort_by(|a, b| a.0[2].total_cmp(&b.0[2]));
    for (p, c) in all {
        let (x, y, near) = on(p);
        dot(x, y, 5.5 * near, c, (0.45 + 0.25 * p[2]).clamp(0.25, 0.85));
    }
    px
}

/// The clouds seen from `angle`, drawn off the UI's thread onto `node`.
fn draw(
    paints: &crate::paint::Outbox,
    node: threers::ui::NodeId,
    clouds: &std::sync::Arc<Scene>,
    angle: (f32, f32),
    ink: Rgba,
) {
    let clouds = clouds.clone();
    crate::paint::request(paints, "scatter3d", node, SIZE.0, SIZE.1, move || {
        Some(paint(&clouds.0, &clouds.1, angle, ink))
    });
}

/// Where it is seen from at first.
pub const FROM: (f32, f32) = (0.6, 0.35);

/// The clouds, turned by dragging; `angle` is kept by whoever shows it.
pub fn view(name: String, clouds: Vec<(Vec<Point>, Rgba)>, ink: Rgba, angle: Rc<Cell<(f32, f32)>>) -> El {
    view_with_edges(name, clouds, vec![], ink, angle)
}

/// [`view`] with `edges` drawn between points (under them).
pub fn view_with_edges(
    name: String,
    clouds: Vec<(Vec<Point>, Rgba)>,
    edges: Vec<Edge>,
    ink: Rgba,
    angle: Rc<Cell<(f32, f32)>>,
) -> El {
    view_hovered(name, clouds, edges, ink, angle, None)
}

/// [`view_with_edges`] telling `on_hover` which point the pointer is over
/// (when that changes; not while dragging).
pub fn view_hovered(
    name: String,
    clouds: Vec<(Vec<Point>, Rgba)>,
    edges: Vec<Edge>,
    ink: Rgba,
    angle: Rc<Cell<(f32, f32)>>,
    on_hover: Option<OnHover>,
) -> El {
    let clouds = std::sync::Arc::new((clouds, edges));
    // (its own while its points and edges are: it is turned in place)
    let id = format!(
        "scatter3d:{name}:{}:{}:{:?}",
        clouds.1.len(),
        clouds
            .0
            .iter()
            .map(|c| c.0.len().to_string())
            .collect::<Vec<_>>()
            .join(","),
        clouds.0.first().and_then(|c| c.0.first())
    );
    let label = name.clone();
    El::host(id, move |ui, input, shell, node| {
        let paints = shell.paints.clone();
        ui.set_semantics(node, Semantics::new(Role::Image).label(label.clone()).focusable(true));
        // (drawn on a thread of its own: a picture takes tens of ms)
        let Some((blank, fresh)) = crate::paint::placeholder("scatter3d", SIZE.0, SIZE.1) else {
            return;
        };
        let shown = ui.add_image(
            node,
            threers::style! { width: 100%; object-fit: contain; cursor: grab; },
            blank,
        );
        if fresh {
            crate::paint::cover(&paints, ui, node, shown, &label);
        }
        draw(&paints, shown, &clouds, angle.get(), ink);
        // (and by the arrow keys)
        let (clouds, angle) = (clouds.clone(), angle.clone());
        let held: Cell<Option<(f32, f32)>> = Cell::new(None);
        let (hover_clouds, hover_angle, on_hover) = (clouds.clone(), angle.clone(), on_hover.clone());
        let over: Cell<Option<(usize, usize)>> = Cell::new(None);
        let turn = move |ui: &mut threers::ui::Ui, by: (f32, f32)| {
            let (yaw, pitch) = angle.get();
            angle.set((yaw + by.0, (pitch + by.1).clamp(-1.4, 1.4)));
            // (the picture is a later one's when the view was made again)
            if !ui.contains(shown) {
                return;
            }
            draw(&paints, shown, &clouds, angle.get(), ink);
        };
        input.on(node, Phase::Bubble, move |shell, ui, e, cx| match e {
            Event::Key { key, .. } => {
                let by = match key.as_str() {
                    "ArrowLeft" => (-0.15, 0.0),
                    "ArrowRight" => (0.15, 0.0),
                    "ArrowUp" => (0.0, -0.15),
                    "ArrowDown" => (0.0, 0.15),
                    _ => return,
                };
                turn(ui, by);
                cx.prevent_default();
                cx.stop_propagation();
            }
            &Event::PointerDown { x, y, .. } => {
                held.set(Some((x, y)));
                cx.capture_pointer();
            }
            &Event::PointerMove { x, y } => {
                if let Some((px, py)) = held.get() {
                    held.set(Some((x, y)));
                    turn(ui, ((x - px) * 0.008, (y - py) * 0.008));
                    return;
                }
                // Over a point? (the picture is as wide as its box, its
                // height to scale)
                let Some(tell) = &on_hover else { return };
                if !ui.contains(shown) {
                    return;
                }
                let r = ui.rect(shown);
                if r.width <= 0.0 {
                    return;
                }
                let k = SIZE.0 as f32 / r.width;
                let at = hit(&hover_clouds.0, hover_angle.get(), (x - r.x) * k, (y - r.y) * k);
                if at != over.get() {
                    over.set(at);
                    tell(shell, at);
                }
            }
            Event::PointerUp { .. } => held.set(None),
            _ => {}
        });
    })
    .css("display: flex; flex-direction: column; align-self: stretch; min-width: 0; position: relative")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// How long one picture of a UMAP-sized cloud takes (timing, by hand).
    #[test]
    #[ignore = "timing"]
    fn time_a_picture() {
        let cloud: Vec<Point> = (0..12_863)
            .map(|i| {
                let f = i as f32;
                [(f * 0.37).sin(), (f * 0.11).cos(), (f * 0.07).sin()]
            })
            .collect();
        let clouds = vec![(cloud, [0.2, 0.5, 0.9, 1.0])];
        let t = std::time::Instant::now();
        for i in 0..10 {
            std::hint::black_box(paint(&clouds, &[], (i as f32 * 0.1, 0.3), [0.5, 0.5, 0.5, 1.0]));
        }
        eprintln!("scatter picture: {:.1} ms", t.elapsed().as_secs_f64() * 100.0);
    }

    fn rows(n: usize, base: f64) -> Vec<Value> {
        (0..n)
            .map(|i| {
                let mut r = serde_json::Map::new();
                for (k, key) in FEATURES.iter().enumerate() {
                    let wobble = ((i * (k + 3)) % 7) as f64 * 0.05;
                    r.insert((*key).into(), json!(base + wobble));
                }
                Value::Object(r)
            })
            .collect()
    }

    /// Two recordings unlike each other are two clouds; alike, one.
    #[test]
    fn unlike_recordings_stand_apart() {
        let centre = |p: &[Point]| p.iter().map(|q| q[0]).sum::<f32>() / p.len() as f32;
        let (a, b, held) = project(&rows(50, 0.0), &rows(50, 9.0)).unwrap();
        assert!((centre(&a) - centre(&b)).abs() > 1.0, "apart along the first axis");
        assert!(held > 0.8, "{held}");
        let (a, b, _) = project(&rows(50, 1.0), &rows(50, 1.0)).unwrap();
        assert!((centre(&a) - centre(&b)).abs() < 0.2, "the same place");
        assert!(a.iter().chain(&b).flatten().all(|v| v.abs() <= 1.0));
        assert!(project(&rows(2, 0.0), &[]).is_none(), "too little to tell");
        assert!(project(&rows(50, 0.0)[..1], &rows(1, 0.0)).is_none());
    }

    #[test]
    fn long_recordings_are_thinned_and_turning_changes_the_picture() {
        let (a, b, _) = project(&rows(5000, 0.0), &rows(40, 3.0)).unwrap();
        assert!(a.len() <= MOST && b.len() == 40);
        let clouds = [(a, [1.0, 0.0, 0.0, 1.0]), (b, [0.0, 0.0, 1.0, 1.0])];
        let ink = [1.0; 4];
        assert_ne!(
            paint(&clouds, &[], (0.0, 0.0), ink),
            paint(&clouds, &[], (0.8, 0.2), ink)
        );
    }
}
