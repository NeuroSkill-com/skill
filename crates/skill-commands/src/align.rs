// SPDX-License-Identifier: GPL-3.0-only
//! Putting embeddings from different models into one space.
//!
//! Each kind (EEG, labels' text, screenshots, the body's readings) is first
//! brought to the same few dimensions by its own principal components, each
//! scaled to unit spread ([`Pca`]); then a kind is turned onto the EEG's
//! space by the orthogonal map that best carries its points onto the EEG's at
//! the same moments ([`procrustes`]). Plain Rust: the sizes are small (a few
//! thousand points, a few hundred dimensions, a dozen components).

/// The first principal components of a set of vectors, and how to project.
pub struct Pca {
    mean: Vec<f64>,
    /// `d` unit directions, each of the input's length.
    basis: Vec<Vec<f64>>,
    /// Each component's spread (to divide by).
    spread: Vec<f64>,
    /// The components wanted: those found, then zeros (a set with fewer
    /// dimensions than wanted is padded, so every kind has `d`).
    d: usize,
}

impl Pca {
    /// The first `d` components of `rows` (all one length), by subspace
    /// iteration from a fixed start (the same rows, the same components).
    pub fn fit(rows: &[Vec<f64>], d: usize) -> Option<Pca> {
        let dim = rows.first()?.len();
        let n = rows.len();
        if n < 2 || dim == 0 || rows.iter().any(|r| r.len() != dim) {
            return None;
        }
        let mean: Vec<f64> = (0..dim)
            .map(|j| rows.iter().map(|r| r[j]).sum::<f64>() / n as f64)
            .collect();
        let centred: Vec<Vec<f64>> = rows
            .iter()
            .map(|r| r.iter().zip(&mean).map(|(a, m)| a - m).collect())
            .collect();
        let k = d.min(dim).min(n - 1).max(1);
        // A fixed, spread-out start (no randomness: reproducible layouts).
        let mut q: Vec<Vec<f64>> = (0..k)
            .map(|i| {
                (0..dim)
                    .map(|j| (((i + 1) * (j + 3)) as f64 * 0.618_034).fract() - 0.5)
                    .collect()
            })
            .collect();
        orthonormalize(&mut q);
        for _ in 0..24 {
            // q ← Xᵀ X q, then orthonormal again.
            let xq: Vec<Vec<f64>> = centred.iter().map(|r| q.iter().map(|b| dot(r, b)).collect()).collect();
            let mut next = vec![vec![0.0; dim]; k];
            for (r, p) in centred.iter().zip(&xq) {
                for (c, w) in next.iter_mut().zip(p) {
                    for (cj, rj) in c.iter_mut().zip(r) {
                        *cj += rj * w;
                    }
                }
            }
            orthonormalize(&mut next);
            q = next;
        }
        let spread = q
            .iter()
            .map(|b| {
                let v = centred.iter().map(|r| dot(r, b).powi(2)).sum::<f64>() / (n - 1) as f64;
                v.sqrt().max(1e-9)
            })
            .collect();
        Some(Pca {
            mean,
            basis: q,
            spread,
            d,
        })
    }

    /// `v` in the components, each at unit spread; `d` long (zeros past those found).
    pub fn project(&self, v: &[f64]) -> Vec<f64> {
        let mut out: Vec<f64> = self
            .basis
            .iter()
            .zip(&self.spread)
            .map(|(b, s)| {
                b.iter()
                    .zip(v)
                    .zip(&self.mean)
                    .map(|((bj, vj), mj)| bj * (vj - mj))
                    .sum::<f64>()
                    / s
            })
            .collect();
        out.resize(self.d, 0.0);
        out
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Gram–Schmidt, in place; a direction that falls to nothing is replaced by
/// one orthogonal to the rest (so the count stays).
fn orthonormalize(vs: &mut [Vec<f64>]) {
    for i in 0..vs.len() {
        for j in 0..i {
            let p = dot(&vs[i], &vs[j]);
            let (head, tail) = vs.split_at_mut(i);
            for (a, b) in tail[0].iter_mut().zip(&head[j]) {
                *a -= p * b;
            }
        }
        let n = dot(&vs[i], &vs[i]).sqrt();
        if n > 1e-12 {
            vs[i].iter_mut().for_each(|a| *a /= n);
        } else {
            let len = vs[i].len();
            vs[i] = (0..len).map(|j| if j == i % len { 1.0 } else { 0.0 }).collect();
        }
    }
}

/// The orthogonal `d`×`d` map `r` that best carries each `x` onto its `y`
/// (least squares: `x·r ≈ y`), from the polar factor of `xᵀy`. `None` with
/// fewer pairs than dimensions (too few to say).
pub fn procrustes(x: &[Vec<f64>], y: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let d = x.first()?.len();
    if x.len() != y.len() || x.len() < d || y.iter().any(|v| v.len() != d) {
        return None;
    }
    // m = xᵀ y
    let mut m = vec![vec![0.0; d]; d];
    for (a, b) in x.iter().zip(y) {
        for i in 0..d {
            for j in 0..d {
                m[i][j] += a[i] * b[j];
            }
        }
    }
    // r = m (mᵀm)^(-1/2): mᵀm = v λ vᵀ.
    let mut mtm = vec![vec![0.0; d]; d];
    for i in 0..d {
        for j in 0..d {
            mtm[i][j] = (0..d).map(|k| m[k][i] * m[k][j]).sum();
        }
    }
    let (lambda, v) = jacobi_eigen(mtm);
    let floor = lambda.iter().cloned().fold(0.0f64, f64::max) * 1e-12;
    // inv_sqrt = v diag(λ^-1/2) vᵀ (directions with no weight left out)
    let mut inv_sqrt = vec![vec![0.0; d]; d];
    for (k, &l) in lambda.iter().enumerate() {
        if l <= floor {
            continue;
        }
        let w = 1.0 / l.sqrt();
        for i in 0..d {
            for j in 0..d {
                inv_sqrt[i][j] += v[i][k] * w * v[j][k];
            }
        }
    }
    let r = (0..d)
        .map(|i| (0..d).map(|j| (0..d).map(|k| m[i][k] * inv_sqrt[k][j]).sum()).collect())
        .collect();
    Some(r)
}

/// `v` turned by `r` (`v·r`).
pub fn apply(r: &[Vec<f64>], v: &[f64]) -> Vec<f64> {
    (0..r.len())
        .map(|j| v.iter().zip(r).map(|(vi, ri)| vi * ri[j]).sum())
        .collect()
}

/// A symmetric matrix's eigenvalues and eigenvectors (columns), by cyclic
/// Jacobi rotations.
fn jacobi_eigen(mut a: Vec<Vec<f64>>) -> (Vec<f64>, Vec<Vec<f64>>) {
    let n = a.len();
    let mut v: Vec<Vec<f64>> = (0..n)
        .map(|i| (0..n).map(|j| f64::from(u8::from(i == j))).collect())
        .collect();
    for _ in 0..100 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j].powi(2))
            .sum();
        if off < 1e-20 {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q].abs() < 1e-300 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (akp, akq) = (row[p], row[q]);
                    row[p] = c * akp - s * akq;
                    row[q] = s * akp + c * akq;
                }
                for k in 0..n {
                    let (apk, aqk) = (a[p][k], a[q][k]);
                    a[p][k] = c * apk - s * aqk;
                    a[q][k] = s * apk + c * aqk;
                }
                for row in v.iter_mut() {
                    let (vkp, vkq) = (row[p], row[q]);
                    row[p] = c * vkp - s * vkq;
                    row[q] = s * vkp + c * vkq;
                }
            }
        }
    }
    ((0..n).map(|i| a[i][i]).collect(), v)
}

/// `points` in `k` clusters by k-means (centres started far apart, from a
/// fixed first: the same points, the same clusters): each point's cluster,
/// and the centres.
pub fn kmeans(points: &[Vec<f64>], k: usize) -> (Vec<usize>, Vec<Vec<f64>>) {
    let n = points.len();
    if n == 0 || k == 0 {
        return (vec![0; n], vec![]);
    }
    let k = k.min(n);
    let dist = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>();
    // Farthest-first: each next centre the point furthest from those chosen.
    let mut centres = vec![points[0].clone()];
    while centres.len() < k {
        let far = (0..n)
            .max_by(|&a, &b| {
                let da = centres
                    .iter()
                    .map(|c| dist(&points[a], c))
                    .fold(f64::INFINITY, f64::min);
                let db = centres
                    .iter()
                    .map(|c| dist(&points[b], c))
                    .fold(f64::INFINITY, f64::min);
                da.total_cmp(&db)
            })
            .unwrap_or(0);
        centres.push(points[far].clone());
    }
    let mut assign = vec![0; n];
    for _ in 0..50 {
        let mut moved = false;
        for (i, p) in points.iter().enumerate() {
            let c = nearest(&centres, p);
            moved |= c != assign[i];
            assign[i] = c;
        }
        let dim = points[0].len();
        let mut sums = vec![vec![0.0; dim]; k];
        let mut counts = vec![0usize; k];
        for (p, &c) in points.iter().zip(&assign) {
            counts[c] += 1;
            for (s, x) in sums[c].iter_mut().zip(p) {
                *s += x;
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                centres[c] = sums[c].iter().map(|s| s / counts[c] as f64).collect();
            }
        }
        if !moved {
            break;
        }
    }
    (assign, centres)
}

/// The centre nearest `p`.
pub fn nearest(centres: &[Vec<f64>], p: &[f64]) -> usize {
    (0..centres.len())
        .min_by(|&a, &b| {
            let d = |c: &[f64]| c.iter().zip(p).map(|(x, y)| (x - y).powi(2)).sum::<f64>();
            d(&centres[a]).total_cmp(&d(&centres[b]))
        })
        .unwrap_or(0)
}

/// How well `points` sit in their clusters (mean silhouette, −1 to 1), from
/// at most `sample` of them (evenly spaced).
pub fn silhouette(points: &[Vec<f64>], assign: &[usize], sample: usize) -> f64 {
    let n = points.len();
    let k = assign.iter().max().map_or(0, |m| m + 1);
    if n < 3 || k < 2 {
        return -1.0;
    }
    let step = n.div_ceil(sample.max(1)).max(1);
    let d = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt();
    let mut total = 0.0;
    let mut counted = 0;
    for i in (0..n).step_by(step) {
        let mut sum = vec![0.0; k];
        let mut cnt = vec![0usize; k];
        for j in (0..n).step_by(step) {
            if j != i {
                sum[assign[j]] += d(&points[i], &points[j]);
                cnt[assign[j]] += 1;
            }
        }
        let own = assign[i];
        if cnt[own] == 0 {
            continue;
        }
        let a = sum[own] / cnt[own] as f64;
        let b = (0..k)
            .filter(|&c| c != own && cnt[c] > 0)
            .map(|c| sum[c] / cnt[c] as f64)
            .fold(f64::INFINITY, f64::min);
        if b.is_finite() {
            total += (b - a) / a.max(b).max(1e-12);
            counted += 1;
        }
    }
    if counted == 0 {
        -1.0
    } else {
        total / f64::from(counted)
    }
}

/// `points` clustered with the `k` (2 to `most`) whose clusters sit best
/// (silhouette): each point's cluster, and the centres.
pub fn clusters(points: &[Vec<f64>], most: usize) -> (Vec<usize>, Vec<Vec<f64>>) {
    // (silhouette, (each point's cluster, the centres))
    type Scored = (f64, (Vec<usize>, Vec<Vec<f64>>));
    let mut best: Option<Scored> = None;
    for k in 2..=most.max(2).min(points.len().max(2)) {
        let found = kmeans(points, k);
        let score = silhouette(points, &found.0, 400);
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, found));
        }
    }
    best.map(|b| b.1).unwrap_or_else(|| (vec![0; points.len()], vec![]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Points turned by a known rotation are carried back exactly.
    #[test]
    fn procrustes_finds_the_rotation() {
        let (c, s) = (0.6f64.cos(), 0.6f64.sin());
        let turn = [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]];
        let x: Vec<Vec<f64>> = (0..30)
            .map(|i| {
                let f = i as f64;
                vec![(f * 0.37).sin(), (f * 0.11).cos(), (f * 0.23).sin() * 0.5]
            })
            .collect();
        let y: Vec<Vec<f64>> = x
            .iter()
            .map(|v| (0..3).map(|j| (0..3).map(|i| v[i] * turn[i][j]).sum()).collect())
            .collect();
        let r = procrustes(&x, &y).unwrap();
        for (a, b) in x.iter().zip(&y) {
            let got = apply(&r, a);
            assert!(got.iter().zip(b).all(|(g, w)| (g - w).abs() < 1e-6), "{got:?} vs {b:?}");
        }
        assert!(procrustes(&x[..2], &y[..2]).is_none(), "fewer pairs than dimensions");
    }

    /// Three blobs are found as three clusters, each point with its own.
    #[test]
    fn clusters_find_the_blobs() {
        let mut pts = vec![];
        for (cx, cy) in [(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)] {
            for i in 0..30 {
                let f = i as f64;
                pts.push(vec![cx + (f * 0.7).sin() * 0.5, cy + (f * 0.3).cos() * 0.5]);
            }
        }
        let (assign, centres) = clusters(&pts, 6);
        assert_eq!(centres.len(), 3, "{centres:?}");
        for blob in 0..3 {
            let c = assign[blob * 30];
            assert!(
                assign[blob * 30..blob * 30 + 30].iter().all(|&a| a == c),
                "a blob is one cluster"
            );
        }
        assert_ne!(assign[0], assign[30]);
    }

    /// The first component lies along the direction the points spread most;
    /// projections have unit spread; fewer dimensions than asked are padded.
    #[test]
    fn pca_finds_the_widest_direction() {
        let rows: Vec<Vec<f64>> = (0..200)
            .map(|i| {
                let t = (i as f64 / 200.0 - 0.5) * 10.0;
                let wobble = ((i * 7) % 13) as f64 * 0.01;
                vec![t, t, wobble]
            })
            .collect();
        let p = Pca::fit(&rows, 5).unwrap();
        let b = &p.basis[0];
        assert!((b[0].abs() - b[1].abs()).abs() < 1e-3 && b[2].abs() < 0.05, "{b:?}");
        let firsts: Vec<f64> = rows.iter().map(|r| p.project(r)[0]).collect();
        let sd = (firsts.iter().map(|x| x * x).sum::<f64>() / (firsts.len() - 1) as f64).sqrt();
        assert!((sd - 1.0).abs() < 1e-6, "{sd}");
        assert_eq!(p.project(&rows[0]).len(), 5, "padded to what was asked");
    }
}
