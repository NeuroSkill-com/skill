// SPDX-License-Identifier: GPL-3.0-only
//! Two stretches of EEG as clouds of their embeddings, laid out in three
//! dimensions by UMAP (the daemon's `/v1/analysis/umap`, rlx-umap on the GPU
//! where there is one): each point one epoch's embedding, near points brain
//! activity alike. Drawn by threers (see [`super::scatter3d`]), turned by
//! dragging. Compare shows its two recordings so; Find, the stretch searched
//! beside the moments found like it.

use super::scatter3d::{self, Point};
use crate::daemon::{Fetch, Request};
use crate::i18n::{t, tf};
use crate::widgets::{self, El, muted_el};
use serde_json::{Value, json};

pub const PATH: &str = "/v1/analysis/umap";

/// Asks for the two stretches (unix seconds) laid out together.
pub fn request(a: (i64, i64), b: (i64, i64), tag: &'static str) -> Request {
    let s = |v: i64| v.max(0) as u64;
    Request::Fetch(Fetch::post(
        PATH,
        json!({
            "aStartUtc": s(a.0), "aEndUtc": s(a.1),
            "bStartUtc": s(b.0), "bEndUtc": s(b.1),
        }),
        tag,
    ))
}

/// What came back: both clouds on the same axes (within -1 to 1), or why
/// there are none.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub a: Vec<Point>,
    pub b: Vec<Point>,
    /// The embeddings' dimension, and what laid them out.
    pub dim: u64,
    pub backend: String,
    pub elapsed_ms: u64,
    /// Why there are no points (`no_embeddings: …`, `too_few_embeddings: …`).
    pub reason: Option<String>,
}

impl Layout {
    pub fn is_empty(&self) -> bool {
        self.a.is_empty() && self.b.is_empty()
    }
}

/// The daemon's answer, read. `session` 0 is A, 1 is B.
pub fn read(v: &Value) -> Option<Layout> {
    if let Some(e) = v["error"].as_str() {
        return Some(Layout {
            reason: Some(e.to_string()),
            ..empty()
        });
    }
    let points = v["points"].as_array()?;
    let (mut a, mut b) = (vec![], vec![]);
    for p in points {
        let c = |k: &str| p[k].as_f64().filter(|x| x.is_finite()).map(|x| x as f32);
        let (Some(x), Some(y), Some(z)) = (c("x"), c("y"), c("z")) else {
            continue;
        };
        if p["session"].as_u64() == Some(1) {
            b.push([x, y, z]);
        } else {
            a.push([x, y, z]);
        }
    }
    fit(&mut a, &mut b);
    Some(Layout {
        a,
        b,
        dim: v["dim"].as_u64().unwrap_or(0),
        backend: v["backend"].as_str().unwrap_or("").to_string(),
        elapsed_ms: v["elapsed_ms"].as_u64().unwrap_or(0),
        reason: v["reason"].as_str().map(str::to_string),
    })
}

/// No points, and no reason given (yet).
pub fn empty() -> Layout {
    Layout {
        a: vec![],
        b: vec![],
        dim: 0,
        backend: String::new(),
        elapsed_ms: 0,
        reason: None,
    }
}

/// Centred on both together and scaled into -1 to 1 (UMAP's units are its
/// own); a stray point does not squeeze the rest.
fn fit(a: &mut [Point], b: &mut [Point]) {
    let n = (a.len() + b.len()) as f32;
    if n == 0.0 {
        return;
    }
    let mut mid = [0.0f32; 3];
    for p in a.iter().chain(b.iter()) {
        for k in 0..3 {
            mid[k] += p[k] / n;
        }
    }
    let mut reach: Vec<f32> = a
        .iter()
        .chain(b.iter())
        .flat_map(|p| (0..3).map(move |k| (p[k] - mid[k]).abs()))
        .collect();
    reach.sort_by(f32::total_cmp);
    let most = reach[(reach.len() - 1) * 98 / 100].max(1e-6);
    for p in a.iter_mut().chain(b.iter_mut()) {
        *p = std::array::from_fn(|k| ((p[k] - mid[k]) / most).clamp(-1.0, 1.0));
    }
}

/// Why there is nothing to show, said plainly.
pub fn why(reason: &str) -> String {
    if reason.starts_with("no_embeddings") || reason.starts_with("no_epochs") {
        t("app.umap.noEmbeddings")
    } else if reason.starts_with("too_few") {
        t("app.umap.tooFew")
    } else {
        reason.to_string()
    }
}

/// The clouds, turned by dragging, in Compare's A and B colours, named
/// `names`, with what laid them out.
pub fn view(
    name: String,
    l: &Layout,
    names: (String, String),
    angle: std::rc::Rc<std::cell::Cell<(f32, f32)>>,
) -> Vec<El> {
    use super::compare::{Side, colour, mark};
    use threers::ui::view::{hstack, text};
    let named = |side: Side, label: String| hstack(widgets::Space::S, [mark(side), text(label).css("font-size: 12px")]);
    let mut out = vec![
        scatter3d::view(
            name,
            vec![(l.a.clone(), colour(Side::A)), (l.b.clone(), colour(Side::B))],
            widgets::color::MUTED(),
            angle,
        ),
        hstack(widgets::Space::L, [named(Side::A, names.0), named(Side::B, names.1)]).css("flex-wrap: wrap"),
    ];
    out.push(muted_el(tf(
        "app.umap.note",
        &[
            ("n", &(l.a.len() + l.b.len()).to_string()),
            ("dim", &l.dim.to_string()),
            ("backend", &l.backend),
            ("secs", &format!("{:.1}", l.elapsed_ms as f64 / 1000.0)),
        ],
    )));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_clouds_onto_the_same_axes() {
        let v = json!({
            "points": [
                { "x": 10.0, "y": 0.0, "z": 0.0, "session": 0, "utc": 1 },
                { "x": 12.0, "y": 1.0, "z": 0.0, "session": 0, "utc": 2 },
                { "x": -10.0, "y": 0.0, "z": 3.0, "session": 1, "utc": 3 },
                { "x": "bad", "session": 1 },
            ],
            "dim": 256, "backend": "metal", "elapsed_ms": 1200,
        });
        let l = read(&v).unwrap();
        assert_eq!((l.a.len(), l.b.len(), l.dim), (2, 1, 256));
        assert!(l.a.iter().chain(&l.b).flatten().all(|c| c.abs() <= 1.0));
        assert!(l.a[0][0] > 0.0 && l.b[0][0] < 0.0, "kept apart");
        assert_eq!(l.backend, "metal");
    }

    #[test]
    fn no_embeddings_is_a_reason_not_a_failure() {
        let l =
            read(&json!({ "points": [], "dim": 0, "reason": "no_embeddings: 40 epochs found but none …" })).unwrap();
        assert!(l.is_empty());
        assert_eq!(why(l.reason.as_deref().unwrap()), t("app.umap.noEmbeddings"));
        let e = read(&json!({ "error": "boom" })).unwrap();
        assert_eq!(e.reason.as_deref(), Some("boom"));
        assert!(read(&json!({})).is_none());
    }

    #[test]
    fn the_request_names_both_stretches() {
        let Request::Fetch(f) = request((10, 20), (30, 40), "t") else {
            panic!()
        };
        let s = format!("{f:?}");
        for k in ["aStartUtc", "aEndUtc", "bStartUtc", "bEndUtc", PATH] {
            assert!(s.contains(k), "{k} in {s}");
        }
    }
}
