//! The byte-level BPE of `rlx-tinystories` checkpoints, read back: merges
//! applied lowest rank first per whitespace-led chunk (GPT-2 style: `" the"`),
//! as its trainer does. The format is its `Bpe::to_bytes`: `[u32 count]`, then
//! per merge in id order `[u32 a][u32 b]`; ids `0..256` are the raw bytes.

use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Bpe {
    ranks: HashMap<(u32, u32), u32>,
    vocab_bytes: Vec<Vec<u8>>,
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\t' | b'\r')
}

/// `[leading whitespace][non-whitespace]` chunks.
fn chunks(text: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let start = i;
        while i < text.len() && is_ws(text[i]) {
            i += 1;
        }
        while i < text.len() && !is_ws(text[i]) {
            i += 1;
        }
        out.push(&text[start..i]);
    }
    out
}

impl Bpe {
    /// Byte-level only (no merges): what a checkpoint without a tokenizer uses.
    pub fn bytes() -> Self {
        Self {
            ranks: HashMap::new(),
            vocab_bytes: (0..256u32).map(|b| vec![b as u8]).collect(),
        }
    }

    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        let rd = |o: usize| Some(u32::from_le_bytes(data.get(o..o + 4)?.try_into().ok()?));
        let n = rd(0)? as usize;
        let mut bpe = Self::bytes();
        for i in 0..n {
            let (a, b) = (rd(4 + i * 8)?, rd(8 + i * 8)?);
            let id = 256 + i as u32;
            let mut bytes = bpe.vocab_bytes.get(a as usize)?.clone();
            bytes.extend_from_slice(bpe.vocab_bytes.get(b as usize)?);
            bpe.ranks.insert((a, b), id);
            bpe.vocab_bytes.push(bytes);
        }
        Some(bpe)
    }

    pub fn vocab_size(&self) -> usize {
        self.vocab_bytes.len()
    }

    fn encode_chunk(&self, chunk: &[u8]) -> Vec<u32> {
        let mut seq: Vec<u32> = chunk.iter().map(|&b| u32::from(b)).collect();
        loop {
            let best = (0..seq.len().saturating_sub(1))
                .filter_map(|i| self.ranks.get(&(seq[i], seq[i + 1])).map(|&id| (i, id)))
                .min_by_key(|&(_, id)| id);
            let Some((i, id)) = best else { break };
            seq[i] = id;
            seq.remove(i + 1);
        }
        seq
    }

    pub fn encode(&self, text: &str) -> Vec<u32> {
        chunks(text.as_bytes())
            .into_iter()
            .flat_map(|c| self.encode_chunk(c))
            .collect()
    }

    /// One token's bytes (a token may hold part of a UTF-8 character).
    pub fn token_bytes(&self, id: u32) -> &[u8] {
        self.vocab_bytes.get(id as usize).map_or(&[], Vec::as_slice)
    }

    pub fn decode(&self, ids: &[u32]) -> String {
        let bytes: Vec<u8> = ids.iter().flat_map(|&i| self.token_bytes(i).iter().copied()).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_apply_in_rank_order_and_round_trip() {
        // merges: (h,e)->256, (256,l)->257
        let mut data = 2u32.to_le_bytes().to_vec();
        for (a, b) in [(u32::from(b'h'), u32::from(b'e')), (256, u32::from(b'l'))] {
            data.extend_from_slice(&a.to_le_bytes());
            data.extend_from_slice(&b.to_le_bytes());
        }
        let bpe = Bpe::from_bytes(&data).unwrap();
        assert_eq!(bpe.vocab_size(), 258);
        let ids = bpe.encode("help hello");
        assert_eq!(ids[0], 257, "h+e, then he+l");
        assert_eq!(bpe.decode(&ids), "help hello");
        assert_eq!(Bpe::bytes().encode("hé").len(), 3, "bytes: é is two");
    }
}
