// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
//! zstd for the terminal logs, in pure Rust (`structured-zstd`). The frames
//! are standard: logs the C library wrote before decode the same.

use std::io::Read as _;

/// Every frame of `data`, decoded and joined (as `zstd::decode_all` did).
pub(crate) fn decode(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    structured_zstd::decoding::StreamingDecoder::new(data).read_to_end(&mut out)?;
    Ok(out)
}

/// One frame of `data` at zstd `level`. Only the Unix terminal recorder
/// writes logs (tty_finalizer, tty_backfill are `cfg(unix)`).
#[cfg(any(unix, test))]
pub(crate) fn encode(data: &[u8], level: i32) -> Vec<u8> {
    structured_zstd::encoding::compress_slice_to_vec(
        data,
        structured_zstd::encoding::CompressionLevel::from_level(level),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `c-zstd-1.5.7.zst` holds twice: the zstd 1.5.7 CLI compressed it
    /// at `-3`, then at `-19`, into two frames back to back.
    fn terminal_text() -> String {
        (0..60)
            .map(|i| {
                format!(
                    "\x1b[1;32m$ \x1b[0mcargo build -p skill-{}\n   Compiling skill-{} v0.0.{}\n",
                    i % 7,
                    i % 7,
                    i % 3
                )
            })
            .collect()
    }

    #[test]
    fn logs_the_c_library_wrote_still_decode() {
        let text = terminal_text();
        let got = decode(include_bytes!("zst/c-zstd-1.5.7.zst")).unwrap();
        assert_eq!(got, [text.as_bytes(), text.as_bytes()].concat());
    }

    #[test]
    fn a_round_trip_gives_the_bytes_back() {
        let text = terminal_text();
        for level in [1, 3, 19] {
            let z = encode(text.as_bytes(), level);
            assert!(
                z.len() < text.len() / 5,
                "level {level}: {} of {} bytes",
                z.len(),
                text.len()
            );
            assert_eq!(decode(&z).unwrap(), text.as_bytes());
        }
        assert_eq!(decode(&encode(b"", 3)).unwrap(), b"");
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(decode(b"not zstd at all").is_err());
    }
}
