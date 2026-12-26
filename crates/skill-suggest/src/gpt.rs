//! A tiny GPT, run here: an `rlx-tinystories` checkpoint (nanoGPT / GPT-2
//! shape — learned positions, pre-LayerNorm blocks with causal multi-head
//! attention and a 4× exact-GELU MLP, final LayerNorm, LM head tied to the
//! token embedding) decoded greedily with a KV cache, in f32 on the CPU. A few
//! million parameters: milliseconds a token, no GPU, nothing to install.
//!
//! The checkpoint (`RLXTS2`): magic, `[u32; 5]` vocab/block/layers/heads/embd,
//! `[u32]` param count, each `[u32 len][name][u32 n][f32 × n]`, then the BPE
//! (`[u32 len][bytes]`, 0 = byte-level). Matrices are `[in, out]`, row-major
//! (`y = x · W`); `wte` is `[vocab, embd]`.

use std::collections::HashMap;
use std::path::Path;

use crate::bpe::Bpe;

const MAGIC_V1: &[u8; 8] = b"RLXTS1\0\0";
const MAGIC_V2: &[u8; 8] = b"RLXTS2\0\0";
const LN_EPS: f32 = 1e-5;

struct Layer {
    ln1_g: Vec<f32>,
    ln1_b: Vec<f32>,
    wq: Vec<f32>,
    wk: Vec<f32>,
    wv: Vec<f32>,
    wo: Vec<f32>,
    ln2_g: Vec<f32>,
    ln2_b: Vec<f32>,
    w1: Vec<f32>,
    b1: Vec<f32>,
    w2: Vec<f32>,
    b2: Vec<f32>,
}

pub struct TinyGpt {
    vocab: usize,
    block: usize,
    heads: usize,
    embd: usize,
    wte: Vec<f32>,
    wpe: Vec<f32>,
    layers: Vec<Layer>,
    lnf_g: Vec<f32>,
    lnf_b: Vec<f32>,
    pub bpe: Bpe,
}

impl TinyGpt {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_bytes(&data).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let mut r = Reader { data, at: 0 };
        let magic = r.take(8)?;
        let v2 = magic == MAGIC_V2;
        if !v2 && magic != MAGIC_V1 {
            return Err("not an rlx-tinystories checkpoint".into());
        }
        let (vocab, block, n_layer, heads, embd) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
        if heads == 0 || embd % heads != 0 || n_layer == 0 || block == 0 {
            return Err("a malformed header".into());
        }
        let n_params = r.u32()?;
        let mut params: HashMap<String, Vec<f32>> = HashMap::new();
        for _ in 0..n_params {
            let len = r.u32()?;
            let name = String::from_utf8(r.take(len)?.to_vec()).map_err(|_| "a param name")?;
            let n = r.u32()?;
            let raw = r.take(n.checked_mul(4).ok_or("too big")?)?;
            params.insert(
                name,
                raw.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
            );
        }
        let bpe = if v2 {
            let len = r.u32()?;
            if len == 0 {
                Bpe::bytes()
            } else {
                Bpe::from_bytes(r.take(len)?).ok_or("a malformed tokenizer")?
            }
        } else {
            Bpe::bytes()
        };
        let mut get = |name: String, n: usize| -> Result<Vec<f32>, String> {
            let p = params.remove(&name).ok_or_else(|| format!("no {name}"))?;
            if p.len() == n {
                Ok(p)
            } else {
                Err(format!("{name}: {} values, not {n}", p.len()))
            }
        };
        let (d, ff) = (embd, 4 * embd);
        let mut layers = Vec::with_capacity(n_layer);
        for i in 0..n_layer {
            layers.push(Layer {
                ln1_g: get(format!("ln1_g{i}"), d)?,
                ln1_b: get(format!("ln1_b{i}"), d)?,
                wq: get(format!("wq{i}"), d * d)?,
                wk: get(format!("wk{i}"), d * d)?,
                wv: get(format!("wv{i}"), d * d)?,
                wo: get(format!("wo{i}"), d * d)?,
                ln2_g: get(format!("ln2_g{i}"), d)?,
                ln2_b: get(format!("ln2_b{i}"), d)?,
                w1: get(format!("w1{i}"), d * ff)?,
                b1: get(format!("b1{i}"), ff)?,
                w2: get(format!("w2{i}"), ff * d)?,
                b2: get(format!("b2{i}"), d)?,
            });
        }
        if bpe.vocab_size() != vocab {
            return Err(format!(
                "the tokenizer has {} tokens, the model {vocab}",
                bpe.vocab_size()
            ));
        }
        Ok(Self {
            vocab,
            block,
            heads,
            embd,
            wte: get("wte".into(), vocab * d)?,
            wpe: get("wpe".into(), block * d)?,
            layers,
            lnf_g: get("lnf_g".into(), d)?,
            lnf_b: get("lnf_b".into(), d)?,
            bpe,
        })
    }

    /// The context it was trained for, in tokens.
    pub fn context(&self) -> usize {
        self.block
    }

    /// Greedy continuation of `prompt`, a token at a time, until `stop` says
    /// the text so far is done (or `max_tokens`, or the context is full).
    /// Returns the new text only.
    pub fn continue_text(&self, prompt: &str, max_tokens: usize, stop: impl Fn(&str) -> bool) -> String {
        let mut ids = self.bpe.encode(prompt);
        // Keep the end of a long prompt, with room to write.
        let room = self.block.saturating_sub(max_tokens.min(self.block / 2)).max(1);
        if ids.len() > room {
            ids.drain(..ids.len() - room);
        }
        if ids.is_empty() {
            return String::new();
        }
        let mut cache = Cache::new(self.layers.len());
        let mut logits = Vec::new();
        for (pos, &id) in ids.iter().enumerate() {
            logits = self.step(id, pos, &mut cache);
        }
        let mut out: Vec<u8> = Vec::new();
        for pos in (ids.len()..self.block).take(max_tokens) {
            let next = argmax(&logits) as u32;
            out.extend_from_slice(self.bpe.token_bytes(next));
            let text = String::from_utf8_lossy(&out);
            if stop(&text) {
                break;
            }
            logits = self.step(next, pos, &mut cache);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// One token through the model at `pos`; its K/V kept. The next token's logits.
    fn step(&self, id: u32, pos: usize, cache: &mut Cache) -> Vec<f32> {
        let d = self.embd;
        let dh = d / self.heads;
        let id = (id as usize).min(self.vocab - 1);
        let mut h: Vec<f32> = (0..d).map(|j| self.wte[id * d + j] + self.wpe[pos * d + j]).collect();
        let scale = 1.0 / (dh as f32).sqrt();
        for (l, layer) in self.layers.iter().enumerate() {
            let x = layer_norm(&h, &layer.ln1_g, &layer.ln1_b);
            let q = matvec(&x, &layer.wq, d, d);
            cache.k[l].extend(matvec(&x, &layer.wk, d, d));
            cache.v[l].extend(matvec(&x, &layer.wv, d, d));
            let t = pos + 1;
            let mut attn = vec![0.0f32; d];
            for head in 0..self.heads {
                let o = head * dh;
                let mut scores: Vec<f32> = (0..t)
                    .map(|s| (0..dh).map(|j| q[o + j] * cache.k[l][s * d + o + j]).sum::<f32>() * scale)
                    .collect();
                softmax(&mut scores);
                for (s, w) in scores.iter().enumerate() {
                    for j in 0..dh {
                        attn[o + j] += w * cache.v[l][s * d + o + j];
                    }
                }
            }
            for (hj, a) in h.iter_mut().zip(matvec(&attn, &layer.wo, d, d)) {
                *hj += a;
            }
            let x = layer_norm(&h, &layer.ln2_g, &layer.ln2_b);
            let mut up = matvec(&x, &layer.w1, d, 4 * d);
            for (u, b) in up.iter_mut().zip(&layer.b1) {
                *u = gelu(*u + b);
            }
            let down = matvec(&up, &layer.w2, 4 * d, d);
            for ((hj, y), b) in h.iter_mut().zip(down).zip(&layer.b2) {
                *hj += y + b;
            }
        }
        let x = layer_norm(&h, &self.lnf_g, &self.lnf_b);
        (0..self.vocab)
            .map(|t| (0..d).map(|j| x[j] * self.wte[t * d + j]).sum())
            .collect()
    }
}

/// Reads the checkpoint's fields in order.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.data.get(self.at..self.at + n).ok_or("cut short")?;
        self.at += n;
        Ok(s)
    }

    fn u32(&mut self) -> Result<usize, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
}

struct Cache {
    k: Vec<Vec<f32>>,
    v: Vec<Vec<f32>>,
}

impl Cache {
    fn new(layers: usize) -> Self {
        Self {
            k: vec![Vec::new(); layers],
            v: vec![Vec::new(); layers],
        }
    }
}

/// `x · W`, `W` `[n_in, n_out]` row-major.
fn matvec(x: &[f32], w: &[f32], n_in: usize, n_out: usize) -> Vec<f32> {
    let mut y = vec![0.0f32; n_out];
    for (i, &xi) in x.iter().enumerate().take(n_in) {
        if xi == 0.0 {
            continue;
        }
        for (yj, wij) in y.iter_mut().zip(&w[i * n_out..(i + 1) * n_out]) {
            *yj += xi * wij;
        }
    }
    y
}

fn layer_norm(x: &[f32], g: &[f32], b: &[f32]) -> Vec<f32> {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let inv = 1.0 / (var + LN_EPS).sqrt();
    x.iter()
        .zip(g)
        .zip(b)
        .map(|((v, g), b)| (v - mean) * inv * g + b)
        .collect()
}

fn softmax(x: &mut [f32]) {
    let max = x.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    for v in x.iter_mut() {
        *v = (*v - max).exp();
        sum += *v;
    }
    for v in x.iter_mut() {
        *v /= sum;
    }
}

/// Exact GELU, `x·Φ(x)`, as rlx's `gelu()` (not the tanh approximation).
fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + erf(x / std::f32::consts::SQRT_2))
}

/// erf to ~1e-7 (Abramowitz & Stegun 7.1.26 refined: W. J. Cody's form is
/// overkill at f32).
fn erf(x: f32) -> f32 {
    let x64 = f64::from(x);
    let t = 1.0 / (1.0 + 0.5 * x64.abs());
    // Numerical Recipes' erfc Chebyshev fit, |error| < 1.2e-7.
    let y = t
        * (-x64 * x64 - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    (if x64 >= 0.0 { 1.0 - y } else { y - 1.0 }) as f32
}

fn argmax(x: &[f32]) -> usize {
    x.iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-layer checkpoint written by hand in the trainer's format.
    fn checkpoint(vocab: usize, block: usize, embd: usize, heads: usize) -> Vec<u8> {
        let d = embd;
        let mut params: Vec<(String, Vec<f32>)> = vec![
            (
                "wte".into(),
                (0..vocab * d).map(|i| ((i * 7 % 13) as f32 - 6.0) * 0.05).collect(),
            ),
            (
                "wpe".into(),
                (0..block * d).map(|i| ((i * 5 % 11) as f32 - 5.0) * 0.01).collect(),
            ),
            ("lnf_g".into(), vec![1.0; d]),
            ("lnf_b".into(), vec![0.0; d]),
        ];
        for (n, len) in [
            ("ln1_g", d),
            ("ln1_b", d),
            ("wq", d * d),
            ("wk", d * d),
            ("wv", d * d),
            ("wo", d * d),
            ("ln2_g", d),
            ("ln2_b", d),
            ("w1", d * 4 * d),
            ("b1", 4 * d),
            ("w2", 4 * d * d),
            ("b2", d),
        ] {
            let v = if n.ends_with("_g") {
                vec![1.0; len]
            } else {
                (0..len).map(|i| ((i * 3 % 7) as f32 - 3.0) * 0.02).collect()
            };
            params.push((format!("{n}0"), v));
        }
        let mut out = MAGIC_V2.to_vec();
        for v in [vocab, block, 1, heads, embd] {
            out.extend_from_slice(&(v as u32).to_le_bytes());
        }
        out.extend_from_slice(&(params.len() as u32).to_le_bytes());
        for (name, data) in params {
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            for x in data {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes()); // byte-level
        out
    }

    #[test]
    fn a_checkpoint_loads_and_decodes_deterministically() {
        let m = TinyGpt::from_bytes(&checkpoint(256, 32, 16, 2)).unwrap();
        assert_eq!(m.context(), 32);
        let a = m.continue_text("ab", 5, |_| false);
        let b = m.continue_text("ab", 5, |_| false);
        assert_eq!(a, b, "greedy: the same every time");
        // The incremental (cached) step equals a fresh run over the longer prompt.
        let first = m.continue_text("ab", 1, |_| false);
        let second = m.continue_text(&format!("ab{first}"), 1, |_| false);
        assert!(
            a.as_bytes().starts_with(format!("{first}{second}").as_bytes()) || first.len() != 1,
            "{a:?} vs {first:?}{second:?}"
        );
    }

    #[test]
    fn bad_checkpoints_are_refused() {
        assert!(TinyGpt::from_bytes(b"nope").is_err());
        let mut c = checkpoint(256, 32, 16, 2);
        c.truncate(c.len() / 2);
        assert!(TinyGpt::from_bytes(&c).is_err());
    }

    #[test]
    fn erf_and_gelu_match_known_values() {
        for (x, want) in [
            (0.0f32, 0.0f32),
            (0.5, 0.520_499_9),
            (1.0, 0.842_700_8),
            (-2.0, -0.995_322_3),
        ] {
            assert!((erf(x) - want).abs() < 1e-6, "erf({x}) = {}", erf(x));
        }
        assert!((gelu(1.0) - 0.841_344_7).abs() < 1e-6);
    }
}
