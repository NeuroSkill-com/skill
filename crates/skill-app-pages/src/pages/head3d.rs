// SPDX-License-Identifier: GPL-3.0-only
//! The head in 3D with the electrodes on its scalp, turned by dragging (or
//! the arrow keys): the Tauri app's electrode head (`ElectrodeHead3D`, drawn
//! by threers in WebAssembly), drawn here in software with threers-ui's
//! `model3d`. The model and the electrode places are that app's: `head.glb`,
//! and MNE's standard 10-05 positions, each snapped onto the scalp.

use crate::prelude::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use threers::math::Vector3;
use threers::ui::Rgba;
use threers::ui::input::{Event, Phase};
use threers::ui::model3d::{Mesh3, Orbit, corner_normals, render_rows_with};

const GLB: &[u8] = include_bytes!("../../../skill-app/assets/models/head.glb");
const POSITIONS: &str = include_str!("../../../skill-app/assets/models/electrode-positions.json");

/// MNE positions are millimetres; the model is about 8.5 units wide. The
/// Tauri view's numbers, but 40 mm higher: on this model they put the
/// frontal sites on the face.
const SCALE: f32 = 0.0235;
const OFFSET: Vector3 = Vector3::new(-0.6 * SCALE, 125.0 * SCALE, 29.0 * SCALE);
/// How far an electrode sits off the scalp.
const LIFT: f32 = 0.1;

struct Head {
    /// Centred on the origin, for the renderer.
    mesh: Mesh3,
    normals: Vec<[[f32; 3]; 3]>,
    /// The scalp in the model's own place, for snapping onto.
    triangles: Vec<[Vector3; 3]>,
    cranium: Vector3,
    centre: Vector3,
}

fn head() -> Option<&'static Head> {
    static HEAD: OnceLock<Option<Head>> = OnceLock::new();
    HEAD.get_or_init(load).as_ref()
}

fn load() -> Option<Head> {
    use threers::core::ObjectKind;
    let mut scene = threers::loaders::GltfLoader::parse_glb(GLB).ok()?;
    for &r in &scene.roots.clone() {
        scene.arena.update_world_matrices(r, threers::math::Matrix4::identity());
    }
    let mut triangles = vec![];
    let (mut lo, mut hi) = (
        Vector3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY),
        Vector3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
    );
    for &r in &scene.roots {
        scene.arena.traverse(r, &mut |_, o| {
            let ObjectKind::Mesh(m) = &o.kind else { return };
            let Some(pos) = m.geometry.get_attribute("position") else {
                return;
            };
            let p = |i: u32| {
                let i = i as usize * 3;
                Vector3::new(pos.array[i], pos.array[i + 1], pos.array[i + 2])
            };
            // (the cranium is found from the geometry's own box, as it was)
            for i in 0..pos.count() as u32 {
                lo = lo.min(p(i));
                hi = hi.max(p(i));
            }
            for t in 0..m.geometry.triangle_count() {
                let [a, b, c] = m.geometry.triangle(t);
                triangles.push([a, b, c].map(|i| p(i).apply_matrix4(&o.matrix_world)));
            }
        });
    }
    if triangles.is_empty() {
        return None;
    }
    // The middle of the upper head, slightly back: the model has a neck.
    let cranium = Vector3::new(0.0, lo.y + (hi.y - lo.y) * 0.6, lo.z + (hi.z - lo.z) * 0.4);
    let (mut wlo, mut whi) = (
        Vector3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY),
        Vector3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
    );
    for t in &triangles {
        for v in t {
            wlo = wlo.min(*v);
            whi = whi.max(*v);
        }
    }
    // Framed on the skull, a little below its middle: the face, not the shoulders.
    let centre = Vector3::new((wlo.x + whi.x) * 0.5, cranium.y - 0.4, cranium.z);
    let _ = (wlo, whi);
    let skin = [0.55, 0.56, 0.64];
    let mesh = Mesh3 {
        positions: triangles.iter().flatten().map(|v| (*v - centre).to_array()).collect(),
        triangles: (0..triangles.len() as u32)
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect(),
        colors: vec![skin; triangles.len()],
    };
    let normals = corner_normals(&mesh);
    Some(Head {
        mesh,
        normals,
        triangles,
        cranium,
        centre,
    })
}

/// How a device sits on the head, and so where its sensors are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// A cap or a headset with 10-10 sites: each at its standard place.
    Cap,
    /// A band across the forehead and over the ears (Muse).
    Band,
    /// Headphones with electrodes round each ear cup (Neurable MW75).
    EarCups,
    /// Earbuds: one channel between the ears (IDUN Guardian, AWEAR).
    InEar,
    /// Headphones that do not say where their sensors are (Vital Neuro):
    /// about the ear cups and the top of the band.
    Headphones,
}

/// The fit of a device of `kind` reading `labels`.
pub fn fit(kind: &str, labels: &[String]) -> Fit {
    let muse = labels.len() == 4
        && ["TP9", "AF7", "AF8", "TP10"]
            .iter()
            .all(|m| labels.iter().any(|l| l.eq_ignore_ascii_case(m)));
    match kind {
        "muse" | "iroh-remote" if muse => Fit::Band,
        "mw75" => Fit::EarCups,
        "idun" | "awear" => Fit::InEar,
        "vital" => Fit::Headphones,
        _ => Fit::Cap,
    }
}

/// The ear canals, in MNE millimetres as placed here (with [`OFFSET`]).
const EARS: [[f32; 3]; 2] = [[-80.0, -80.0, -12.0], [80.0, -80.0, -12.0]];
/// The top of the head (Cz).
const TOP: [f32; 3] = [0.4, 60.0, -9.0];

/// Where the `i`th of `n` sensors, `label`, of a device of `fit` sits, in
/// MNE millimetres: one place, or two for a channel between the ears.
fn spots(fit: Fit, label: &str, i: usize, n: usize) -> Vec<[f32; 3]> {
    let up = label.to_ascii_uppercase();
    match fit {
        Fit::Cap => vec![],
        // Where a Muse touches: its band is higher on the forehead than
        // 10-10's AF7/AF8 on this model, and on the ears rather than behind.
        Fit::Band => match up.as_str() {
            "TP9" => vec![[-86.0, -70.0, -28.0]],
            "AF7" => vec![[-42.0, -4.0, 66.0]],
            "AF8" => vec![[42.0, -4.0, 66.0]],
            "TP10" => vec![[86.0, -70.0, -28.0]],
            _ => vec![],
        },
        // Six round each cup: the left's first (odd 10-10 numbers are left).
        Fit::EarCups => {
            let left = up
                .chars()
                .last()
                .and_then(|c| c.to_digit(10))
                .map_or(i < n / 2, |d| d % 2 == 1);
            let side = if left { 0 } else { 1 };
            let k = if left { i } else { i.saturating_sub(n / 2) } as f32;
            let per = (n / 2).max(1) as f32;
            let a = k / per * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let [x, y, z] = EARS[side];
            vec![[x * 1.08, y + 30.0 * a.sin(), z + 30.0 * a.cos()]]
        }
        Fit::InEar => EARS.to_vec(),
        Fit::Headphones => match i {
            0 => vec![EARS[0]],
            1 => vec![EARS[1]],
            _ => vec![TOP],
        },
    }
}

/// Where the band of a device of `fit` runs, in MNE millimetres.
fn band_stops(fit: Fit) -> Vec<[f32; 3]> {
    match fit {
        Fit::Band => ["TP9", "AF7", "AF8", "TP10"]
            .iter()
            .flat_map(|l| spots(fit, l, 0, 4))
            .collect(),
        Fit::EarCups | Fit::Headphones => vec![EARS[0], [-60.0, 30.0, -10.0], TOP, [60.0, 30.0, -10.0], EARS[1]],
        Fit::Cap | Fit::InEar => vec![],
    }
}

/// A place in MNE millimetres on the scalp, lifted off it, centred as the
/// mesh is; and which way is out there.
fn on_scalp(h: &Head, mm: [f32; 3]) -> (Vector3, Vector3) {
    let target = Vector3::new(mm[0], mm[1], mm[2]) * SCALE + OFFSET;
    let (on, out) = snap(h, target);
    (on + out * LIFT - h.centre, out)
}

/// Where the `i`th of `n` sensors of a device of `fit`, `label`, is drawn.
fn sensor(h: &Head, fit: Fit, label: &str, i: usize, n: usize) -> Vec<Vector3> {
    match fit {
        Fit::Cap => placed(label).map(|(p, _)| p).into_iter().collect(),
        _ => spots(fit, label, i, n)
            .into_iter()
            .map(|mm| on_scalp(h, mm).0)
            .collect(),
    }
}

/// Where an electrode named `label` (10-05, any case) sits on the scalp,
/// lifted off it, centred as the mesh is; and which way is out there.
fn placed(label: &str) -> Option<(Vector3, Vector3)> {
    static AT: OnceLock<HashMap<String, (Vector3, Vector3)>> = OnceLock::new();
    let at = AT.get_or_init(|| {
        let Some(h) = head() else { return HashMap::new() };
        let raw: HashMap<String, serde_json::Value> = serde_json::from_str(POSITIONS).unwrap_or_default();
        raw.into_iter()
            .filter_map(|(name, v)| {
                let p = v["pos"].as_array()?;
                let mm = |i: usize| p.get(i).and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32;
                let target = Vector3::new(mm(0), mm(1), mm(2)) * SCALE + OFFSET;
                let (on, out) = snap(h, target);
                Some((name.to_lowercase(), (on + out * LIFT - h.centre, out)))
            })
            .collect()
    });
    at.get(&label.trim().to_lowercase()).copied()
}

/// Where the ray from the cranium towards `target` leaves the head, and the
/// outward normal there; missing, the cranium's direction.
fn snap(h: &Head, target: Vector3) -> (Vector3, Vector3) {
    let dir = (target - h.cranium).normalize();
    let mut far: Option<(f32, Vector3)> = None;
    for t in &h.triangles {
        if let Some(d) = ray_triangle(h.cranium, dir, t)
            && far.is_none_or(|(fd, _)| d > fd)
        {
            far = Some((d, (t[1] - t[0]).cross(t[2] - t[0]).normalize()));
        }
    }
    match far {
        Some((d, n)) => {
            let p = h.cranium + dir * d;
            (p, if n.dot(p - h.cranium) < 0.0 { -n } else { n })
        }
        None => (target, dir),
    }
}

/// Möller–Trumbore, both faces: the distance along `dir`, if it hits.
fn ray_triangle(origin: Vector3, dir: Vector3, t: &[Vector3; 3]) -> Option<f32> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-9 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = e2.dot(q) * inv;
    (d > 1e-6).then_some(d)
}

/// Seen from the front, a little above and to the side.
const FROM: (f32, f32) = (-0.3, 0.2);

/// Where the head is seen from: one for the app, kept as it is turned.
pub fn angle() -> Rc<Cell<(f32, f32)>> {
    thread_local!(static ANGLE: Rc<Cell<(f32, f32)>> = Rc::new(Cell::new(FROM)));
    ANGLE.with(Rc::clone)
}
const DISTANCE: f32 = 15.0;

/// The head and its electrodes, `size` pixels square (for a screen `scale`
/// times as dense): `electrodes` are (name, colour) pairs.
fn picture(fit: Fit, electrodes: &[(String, Rgba)], angle: (f32, f32), size: u32, dark: bool) -> Option<Vec<u8>> {
    let t = std::time::Instant::now();
    let px = gpu::picture(fit, electrodes, angle, size, dark).or_else(|| software(fit, electrodes, angle, size, dark));
    if std::env::var_os("SKILL_HEAD_TIMES").is_some() {
        eprintln!("head {size}px: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    }
    px
}

/// [`picture`], drawn off the UI's thread onto `node`.
fn draw(
    paints: &crate::paint::Outbox,
    node: threers::ui::NodeId,
    fit: Fit,
    electrodes: &[(String, Rgba)],
    angle: (f32, f32),
    px: u32,
    dark: bool,
) {
    let electrodes = electrodes.to_vec();
    crate::paint::request(paints, "head3d", node, px, px, move || {
        picture(fit, &electrodes, angle, px, dark)
    });
}

/// [`picture`] drawn on the CPU, where there is no GPU to draw it.
fn software(fit: Fit, electrodes: &[(String, Rgba)], angle: (f32, f32), size: u32, dark: bool) -> Option<Vec<u8>> {
    let h = head()?;
    let orbit = Orbit {
        yaw: angle.0,
        pitch: angle.1,
        distance: DISTANCE,
    };
    let mut px = render_rows_with(&h.mesh, &h.normals, &orbit, size, size, [-0.6, -0.8, -0.5], 4, 0..size);
    if !dark {
        // (the same head, lighter: it is grey on a light card)
        for p in px.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] > 0) {
            for c in &mut p[..3] {
                *c = (u16::from(*c) * 3 / 4 + 64) as u8;
            }
        }
    }
    // The camera as model3d's: looking at the origin, 35° across.
    let eye = {
        let e = orbit.eye();
        Vector3::new(e[0], e[1], e[2])
    };
    let fwd = (-eye).normalize();
    let right = fwd.cross(Vector3::new(0.0, 1.0, 0.0)).normalize();
    let up = right.cross(fwd);
    let f = 1.0 / (35f32.to_radians() / 2.0).tan();
    let s = size as f32;
    let project = |p: Vector3| {
        let d = p - eye;
        let z = d.dot(fwd);
        (z > 0.1).then(|| {
            (
                (d.dot(right) / z * f * 0.5 + 0.5) * s,
                (0.5 - d.dot(up) / z * f * 0.5) * s,
                z,
            )
        })
    };
    band(&mut px, size, h, &band_stops(fit), eye, &project, dark);
    let n = electrodes.len();
    let mut dots: Vec<(f32, f32, f32, Rgba)> = (electrodes.iter().enumerate())
        .flat_map(|(i, (name, colour))| sensor(h, fit, name, i, n).into_iter().map(move |p| (p, *colour)))
        // (one with the head between it and the eye is not seen)
        .filter(|(p, _)| !hidden(h, *p, eye))
        .filter_map(|(p, colour)| project(p).map(|(x, y, z)| (x, y, z, colour)))
        .collect();
    dots.sort_by(|a, b| b.2.total_cmp(&a.2));
    let r = (s * 0.028).max(4.0);
    for (x, y, _, c) in dots {
        disc(&mut px, size, x, y, r + 1.5, [1.0, 1.0, 1.0, 0.9]);
        disc(&mut px, size, x, y, r, c);
    }
    Some(px)
}

/// A device's band through `stops` (MNE millimetres), over the scalp,
/// where it is seen.
fn band(
    px: &mut [u8],
    size: u32,
    h: &Head,
    stops: &[[f32; 3]],
    eye: Vector3,
    project: &dyn Fn(Vector3) -> Option<(f32, f32, f32)>,
    dark: bool,
) {
    let stops: Vec<Vector3> = stops.iter().map(|mm| on_scalp(h, *mm).0).collect();
    if stops.len() < 2 {
        return;
    }
    let ink = if dark {
        [0.75, 0.75, 0.82, 0.85]
    } else {
        [0.18, 0.18, 0.22, 0.8]
    };
    let cranium = h.cranium - h.centre;
    for w in stops.windows(2) {
        for i in 0..=40 {
            let t = i as f32 / 40.0;
            // (on the scalp, as the sensors are: snapped onto it, lifted off)
            let toward = w[0] + (w[1] - w[0]) * t - cranium;
            let (on, out) = snap(h, h.cranium + toward);
            let p = on + out * LIFT - h.centre;
            if hidden(h, p, eye) {
                continue;
            }
            if let Some((x, y, _)) = project(p) {
                disc(px, size, x, y, (size as f32 * 0.008).max(1.5), ink);
            }
        }
    }
}

/// Whether the head is between `p` (centred, as the mesh) and `eye`.
fn hidden(h: &Head, p: Vector3, eye: Vector3) -> bool {
    let to = eye - p;
    let (dir, far) = (to.normalize(), to.length());
    let from = p + h.centre;
    h.triangles
        .iter()
        .any(|t| ray_triangle(from, dir, t).is_some_and(|d| d > 0.02 && d < far))
}

/// A round dot, its edge smoothed.
fn disc(px: &mut [u8], size: u32, x: f32, y: f32, r: f32, c: Rgba) {
    let encode = |v: f32| f32::from(threers::math::srgb::linear_to_srgb(v.clamp(0.0, 1.0)));
    let (x0, x1) = ((x - r - 1.0).max(0.0) as u32, ((x + r + 1.0) as u32).min(size - 1));
    let (y0, y1) = ((y - r - 1.0).max(0.0) as u32, ((y + r + 1.0) as u32).min(size - 1));
    for py in y0..=y1 {
        for qx in x0..=x1 {
            let d = ((qx as f32 + 0.5 - x).powi(2) + (py as f32 + 0.5 - y).powi(2)).sqrt();
            let a = (r + 0.5 - d).clamp(0.0, 1.0) * c[3];
            if a <= 0.0 {
                continue;
            }
            let i = ((py * size + qx) * 4) as usize;
            for k in 0..3 {
                px[i + k] = (encode(c[k]) * a + f32::from(px[i + k]) * (1.0 - a)) as u8;
            }
            px[i + 3] = (a * 255.0 + f32::from(px[i + 3]) * (1.0 - a)).min(255.0) as u8;
        }
    }
}

/// The head, `size` pixels square, the electrodes coloured `electrodes`
/// says; `angle` is kept by whoever shows it. `None` if there is no model.
pub fn view(
    name: String,
    fit: Fit,
    electrodes: Vec<(String, Rgba)>,
    size: f32,
    angle: Rc<Cell<(f32, f32)>>,
) -> Option<El> {
    head()?;
    let dark = !crate::widgets::color::is_light();
    // (drawn twice as dense as laid out, for a sharp picture on a Retina screen)
    let px = (size * 2.0) as u32;
    let id = format!("head3d:{fit:?}:{electrodes:?}:{px}:{dark}");
    let label = name;
    Some(
        El::host(id, move |ui, input, shell, node| {
            let paints = shell.paints.clone();
            ui.set_semantics(node, Semantics::new(Role::Image).label(label.clone()).focusable(true));
            // (drawn on a thread of its own: the GPU's picture is read back,
            // the CPU's takes tens of ms)
            let Some((blank, fresh)) = crate::paint::placeholder("head3d", px, px) else {
                return;
            };
            let shown = ui.add_image(
                node,
                threers::style! { width: {size}; height: {size}; object-fit: contain; cursor: grab; },
                blank,
            );
            if fresh {
                crate::paint::cover(&paints, ui, node, shown, &label);
            }
            draw(&paints, shown, fit, &electrodes, angle.get(), px, dark);
            let (electrodes, angle) = (electrodes.clone(), angle.clone());
            let held: Cell<Option<(f32, f32)>> = Cell::new(None);
            let turn = move |ui: &mut threers::ui::Ui, by: (f32, f32)| {
                // (the picture is a later one's when the view was made again)
                if !ui.contains(shown) {
                    return;
                }
                let (yaw, pitch) = angle.get();
                angle.set((yaw + by.0, (pitch + by.1).clamp(-0.6, 1.3)));
                draw(&paints, shown, fit, &electrodes, angle.get(), px, dark);
            };
            input.on(node, Phase::Bubble, move |_, ui, e, cx| match e {
                Event::Key { key, .. } => {
                    let by = match key.as_str() {
                        "ArrowLeft" => (-0.2, 0.0),
                        "ArrowRight" => (0.2, 0.0),
                        "ArrowUp" => (0.0, 0.15),
                        "ArrowDown" => (0.0, -0.15),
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
                    if let Some((px0, py0)) = held.get() {
                        held.set(Some((x, y)));
                        turn(ui, ((x - px0) * 0.01, (y - py0) * 0.01));
                    }
                }
                Event::PointerUp { .. } => held.set(None),
                _ => {}
            });
        })
        .css(&format!(
            "width: {size}px; height: {size}px; flex-shrink: 0; position: relative"
        )),
    )
}

/// The head drawn on the GPU, as the Tauri app drew it: its physical
/// material and five lights, the electrodes as lit spheres, the band as a
/// chain of beads over the scalp, four samples a pixel. One renderer and
/// scene, made once and kept (the UI's thread draws it).
mod gpu {
    use threers::PerspectiveCamera;
    use threers::core::{Mesh, Object3D, ObjectId, ObjectKind};
    use threers::geometries::SphereGeometry;
    use threers::lights::{AmbientLight, DirectionalLight};
    use threers::materials::{Material, PhysicalMaterial, StandardMaterial};
    use threers::math::{Color, Vector3};
    use threers::renderer::HeadlessRenderer;
    use threers::scene::Scene;

    use super::{DISTANCE, Fit, GLB, Head, Rgba, band_stops, head, on_scalp, sensor};

    struct Gpu {
        scene: Scene,
        renderer: Option<(HeadlessRenderer, u32)>,
        meshes: Vec<ObjectId>,
        /// The lights, the electrodes and the band: made again when they change.
        lights: Vec<ObjectId>,
        marks: Vec<ObjectId>,
        drawn: Option<(bool, String)>,
    }

    /// Made on a thread of its own (starting the GPU takes a second), then
    /// used here; till then, and where there is none, the CPU draws.
    enum Ready {
        Not,
        Making,
        Made(Box<Gpu>),
        Failed,
    }

    static GPU: std::sync::Mutex<Ready> = std::sync::Mutex::new(Ready::Not);

    pub fn picture(
        fit: Fit,
        electrodes: &[(String, Rgba)],
        angle: (f32, f32),
        size: u32,
        dark: bool,
    ) -> Option<Vec<u8>> {
        // (none in a test: drawn on the CPU then)
        if cfg!(test) || std::env::var_os("SKILL_HEAD_CPU").is_some() {
            return None;
        }
        let mut ready = GPU.try_lock().ok()?;
        match &mut *ready {
            Ready::Made(g) => draw(g, head()?, fit, electrodes, angle, size, dark),
            Ready::Not => {
                *ready = Ready::Making;
                std::thread::spawn(move || {
                    let made = made().and_then(|mut g| {
                        let r = HeadlessRenderer::builder().size(size, size).lazy(true).build().ok()?;
                        g.renderer = Some((r, size));
                        if let Some((r, _)) = g.renderer.as_mut() {
                            r.set_msaa(4);
                        }
                        Some(g)
                    });
                    if let Ok(mut ready) = GPU.lock() {
                        *ready = made.map_or(Ready::Failed, |g| Ready::Made(Box::new(g)));
                    }
                });
                None
            }
            Ready::Making | Ready::Failed => None,
        }
    }

    fn made() -> Option<Gpu> {
        let loaded = threers::loaders::GltfLoader::parse_glb(GLB).ok()?;
        let mut scene = Scene::new();
        scene.background = Color::new(0.0, 0.0, 0.0);
        scene.background_alpha = 0.0;
        let roots = threers::loaders::gltf_add_to_scene(&mut scene, loaded);
        let mut meshes = vec![];
        for r in roots {
            scene.arena.traverse(r, &mut |id, o| {
                if matches!(o.kind, ObjectKind::Mesh(_)) {
                    meshes.push(id);
                }
            });
        }
        Some(Gpu {
            scene,
            renderer: None,
            meshes,
            lights: vec![],
            marks: vec![],
            drawn: None,
        })
    }

    fn draw(
        g: &mut Gpu,
        h: &Head,
        fit: Fit,
        electrodes: &[(String, Rgba)],
        angle: (f32, f32),
        size: u32,
        dark: bool,
    ) -> Option<Vec<u8>> {
        let key = (dark, format!("{fit:?}{electrodes:?}"));
        if g.drawn.as_ref() != Some(&key) {
            if g.drawn.as_ref().is_none_or(|(d, _)| *d != dark) {
                theme(g, dark);
            }
            marks(g, h, fit, electrodes, dark);
            g.drawn = Some(key);
        }
        if g.renderer.as_ref().is_none_or(|(_, s)| *s != size) {
            let mut r = HeadlessRenderer::builder().size(size, size).lazy(true).build().ok()?;
            r.set_msaa(4);
            g.renderer = Some((r, size));
        }
        let orbit = threers::ui::model3d::Orbit {
            yaw: angle.0,
            pitch: angle.1,
            distance: DISTANCE,
        };
        let e = orbit.eye();
        let mut camera = PerspectiveCamera::new(35.0, 1.0, 0.1, 100.0);
        camera.position = h.centre + Vector3::new(e[0], e[1], e[2]);
        camera.look_at(h.centre);
        let (r, _) = g.renderer.as_mut()?;
        Some(r.render_to_rgba(&mut g.scene, &camera))
    }

    /// The head's material and the lights, for the theme (the Tauri view's).
    fn theme(g: &mut Gpu, dark: bool) {
        let skin = std::sync::Arc::new(Material::Physical(PhysicalMaterial {
            // A matte, neutral grey, as Apple shows a product: light on a
            // dark card, a little darker on a light one.
            color: Color::from_hex(if dark { 0x9a9aa6 } else { 0xb8b8c2 }),
            roughness: 0.55,
            metalness: 0.0,
            clearcoat: 0.25,
            clearcoat_roughness: 0.35,
            emissive: Color::from_hex(0x000000),
            emissive_intensity: 0.0,
            ..Default::default()
        }));
        for &id in &g.meshes {
            if let Some(Object3D {
                kind: ObjectKind::Mesh(m),
                ..
            }) = g.scene.get_mut(id)
            {
                m.material = skin.clone();
            }
        }
        for id in g.lights.drain(..) {
            g.scene.arena.remove_subtree(id);
        }
        let ambient = Object3D::light(AmbientLight::new(Color::from_hex(0xffffff), 0.45));
        g.lights.push(g.scene.add(ambient));
        // A studio's: a warm key from above and to the front, a cool fill from
        // the other side, a rim from behind to set the head off the card, and
        // a little from below.
        let _ = dark;
        let lights = [
            (0xfff4e8, 1.6, (5.0, 8.0, 7.0)),
            (0xdfe8ff, 0.55, (-7.0, 2.0, 4.0)),
            (0xffffff, 0.9, (-2.0, 5.0, -9.0)),
            (0xffffff, 0.15, (0.0, -6.0, 3.0)),
        ];
        for (c, i, (x, y, z)) in lights {
            let from = Vector3::new(x, y, z);
            let l = DirectionalLight::new(Color::from_hex(c), i).with_direction((-from).normalize());
            g.lights.push(g.scene.add(Object3D::light(l)));
        }
    }

    /// The electrodes as spheres in their colours, and the band as beads.
    fn marks(g: &mut Gpu, h: &Head, fit: Fit, electrodes: &[(String, Rgba)], dark: bool) {
        for id in g.marks.drain(..) {
            g.scene.arena.remove_subtree(id);
        }
        let ball = |radius: f32, colour: Color, glow: f32| {
            let m = StandardMaterial {
                color: colour,
                roughness: 0.4,
                metalness: 0.0,
                emissive: colour,
                emissive_intensity: glow,
                ..Default::default()
            };
            Mesh::new(SphereGeometry::new(radius, 24, 16), Material::Standard(m))
        };
        let n = electrodes.len();
        for (i, (name, c)) in electrodes.iter().enumerate() {
            for p in sensor(h, fit, name, i, n) {
                let mut o = Object3D::mesh(ball(0.24, Color::new(c[0], c[1], c[2]), 0.45));
                o.position = p + h.centre;
                g.marks.push(g.scene.add(o));
            }
        }
        let stops: Vec<Vector3> = band_stops(fit).iter().map(|mm| on_scalp(h, *mm).0).collect();
        let ink = if dark {
            Color::from_hex(0xd8d8e8)
        } else {
            Color::from_hex(0x3a3a48)
        };
        let cranium = h.cranium - h.centre;
        for w in stops.windows(2) {
            for k in 0..=30 {
                let t = k as f32 / 30.0;
                let toward = w[0] + (w[1] - w[0]) * t - cranium;
                let (on, out) = super::snap(h, h.cranium + toward);
                let mut o = Object3D::mesh(ball(0.06, ink, 0.1));
                o.position = on + out * super::LIFT * 0.6;
                g.marks.push(g.scene.add(o));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long one CPU picture of the head takes (timing, by hand).
    #[test]
    #[ignore = "timing"]
    fn time_a_picture() {
        let e = vec![
            ("TP9".to_string(), [0.2, 0.8, 0.3, 1.0]),
            ("AF7".to_string(), [0.9, 0.2, 0.2, 1.0]),
        ];
        let fit = fit("muse", &["TP9".into(), "AF7".into(), "AF8".into(), "TP10".into()]);
        software(fit, &e, FROM, 480, true);
        let t = std::time::Instant::now();
        for i in 0..5 {
            std::hint::black_box(software(fit, &e, (FROM.0 + i as f32 * 0.1, FROM.1), 480, true));
        }
        eprintln!("head picture (CPU): {:.1} ms", t.elapsed().as_secs_f64() * 200.0);
    }

    /// The model loads, every 10-20 electrode lands on the scalp, and the
    /// front ones are in front.
    #[test]
    fn the_electrodes_sit_on_the_head() {
        assert!(head().is_some_and(|h| h.mesh.triangles.len() > 1000));
        for n in ["Fp1", "Fz", "Cz", "Pz", "O1", "T7", "TP9", "AF8", "tp10"] {
            assert!(placed(n).is_some(), "{n}");
        }
        let z = |n: &str| placed(n).unwrap().0.z;
        assert!(z("Fpz") > z("Cz") && z("Cz") > z("Oz"), "front is +z");
        let x = |n: &str| placed(n).unwrap().0.x;
        assert!(x("T7") < 0.0 && x("T8") > 0.0, "left is -x");
        assert!(placed("CH1").is_none());
    }

    /// A Muse's four: the forehead pair above the eyes and the ear pair on
    /// the ears, joined by its band.
    #[test]
    fn each_device_has_its_sensors_where_it_sits() {
        let h = head().unwrap();
        let labels = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let muse = labels(&["TP9", "AF7", "AF8", "TP10"]);
        assert_eq!(fit("muse", &muse), Fit::Band);
        assert_eq!(fit("emotiv", &labels(&["AF3", "AF4", "T7", "T8", "Pz"])), Fit::Cap);
        assert_eq!(fit("mw75", &labels(&skill_constants::MW75_CHANNEL_NAMES)), Fit::EarCups);
        assert_eq!(fit("idun", &labels(&["EEG"])), Fit::InEar);
        // A Muse: the forehead pair on the forehead, the ear pair on the ears.
        let at = |f: Fit, l: &str, i: usize, n: usize| sensor(h, f, l, i, n);
        let af7 = at(Fit::Band, "AF7", 1, 4)[0].y;
        let (brow, fz) = (placed("Fp1").unwrap().0.y, placed("Fz").unwrap().0.y);
        assert!(af7 > brow - 0.2 && af7 < fz, "on the forehead: {brow} < {af7} < {fz}");
        assert!(at(Fit::Band, "TP9", 0, 4)[0].z > placed("TP9").unwrap().0.z);
        // MW75: six round each ear, left on the left.
        let mw: Vec<Vector3> = (skill_constants::MW75_CHANNEL_NAMES.iter().enumerate())
            .flat_map(|(i, l)| at(Fit::EarCups, l, i, 12))
            .collect();
        assert_eq!(mw.len(), 12);
        assert!(mw[..6].iter().all(|p| p.x < -1.0) && mw[6..].iter().all(|p| p.x > 1.0));
        // In the ears: both.
        let ears = at(Fit::InEar, "EEG", 0, 1);
        assert!(ears.len() == 2 && ears[0].x < 0.0 && ears[1].x > 0.0);
        // A cap: 10-10, none for an unknown name.
        assert!(at(Fit::Cap, "Cz", 0, 1)[0].y > 2.0);
        assert!(at(Fit::Cap, "CH1", 0, 1).is_empty());
        // From the front, a Muse's four show.
        let red = [1.0, 0.0, 0.0, 1.0];
        let four: Vec<_> = muse.iter().map(|n| (n.clone(), red)).collect();
        let reds = |p: &[u8]| p.as_chunks::<4>().0.iter().filter(|c| c[0] > 200 && c[1] < 80).count();
        let front = picture(Fit::Band, &four, (0.0, 0.1), 200, true).unwrap();
        assert!(reds(&front) > 4 * 30, "{}", reds(&front));
    }

    /// From the front the forehead electrodes show and the back ones do not;
    /// turned, the picture changes.
    #[test]
    fn what_shows_follows_the_angle() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let both = vec![("AF7".to_string(), red), ("O1".to_string(), red)];
        let front = picture(Fit::Cap, &both, (0.0, 0.2), 120, true).unwrap();
        let reds = |p: &[u8]| p.as_chunks::<4>().0.iter().filter(|c| c[0] > 200 && c[1] < 80).count();
        let only_af7 = picture(Fit::Cap, &both[..1], (0.0, 0.2), 120, true).unwrap();
        assert!(reds(&front) > 10);
        assert_eq!(reds(&front), reds(&only_af7), "O1 is behind the head");
        assert_ne!(front, picture(Fit::Cap, &both, (1.2, 0.2), 120, true).unwrap());
    }
}
