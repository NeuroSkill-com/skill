// SPDX-License-Identifier: GPL-3.0-only
//! Deleting a downloaded model's files from the HuggingFace cache.
//!
//! The cache is shared with other tools (`~/.cache/huggingface/hub`), so
//! this removes only what the entry names, only inside that repo's own
//! folder, and a blob only when no snapshot still links to it:
//!
//! ```text
//! models--{org}--{repo}/
//!     blobs/{sha256}                       ← the bytes
//!     snapshots/{commit}/{filename}        ← symlink (Unix) / hardlink or copy (Windows)
//! ```
//!
//! Models discovered in another app's cache (LM Studio, Ollama, …) are never
//! touched: deleting one only forgets it.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use super::types::LlmModelEntry;

/// What a removal freed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Removed {
    /// Snapshot entries and blobs removed.
    pub files: usize,
    /// Bytes given back to the disk (blobs, and snapshot copies).
    pub bytes: u64,
}

/// Removes `entry`'s downloaded files (every shard) from the HuggingFace cache.
pub fn remove_downloaded(entry: &LlmModelEntry) -> io::Result<Removed> {
    if entry.is_discovered() {
        return Ok(Removed::default());
    }
    remove_from_model_dir(&skill_data::util::hf_model_dir(&entry.repo), entry.all_filenames())
}

/// Removes `files` (paths inside a snapshot) from every snapshot of the repo
/// cached at `model_dir`, and each blob they pointed at that no remaining
/// snapshot entry still uses.
pub fn remove_from_model_dir<'a>(model_dir: &Path, files: impl IntoIterator<Item = &'a str>) -> io::Result<Removed> {
    let mut removed = Removed::default();
    let snapshots = model_dir.join("snapshots");
    let blobs = model_dir.join("blobs");
    let (Ok(snap_dirs), Ok(blobs_root)) = (std::fs::read_dir(&snapshots), blobs.canonicalize()) else {
        return Ok(removed);
    };
    let commits: Vec<PathBuf> = snap_dirs
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    let mut candidates: HashSet<PathBuf> = HashSet::new();

    for file in files {
        // A name that climbs out of the snapshot is not one of ours.
        if Path::new(file)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        for commit in &commits {
            let entry = commit.join(file);
            let Ok(meta) = std::fs::symlink_metadata(&entry) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                // Unix: the link names its blob.
                if let Ok(target) = entry.canonicalize() {
                    if target.starts_with(&blobs_root) {
                        candidates.insert(target);
                    }
                }
            } else if meta.is_file() {
                // Windows: a hard link or a copy, its blob named by its hash.
                if let Ok(sha) = super::download::sha256_file_hex_reporting(&entry, None) {
                    let blob = blobs_root.join(sha);
                    if blob.is_file() {
                        candidates.insert(blob);
                    }
                }
                removed.bytes += meta.len();
            } else {
                continue;
            }
            std::fs::remove_file(&entry)?;
            removed.files += 1;
        }
    }

    // A blob goes only when nothing left in any snapshot uses it.
    let still_used = in_use(&snapshots);
    for blob in candidates {
        if still_used.contains(&blob) {
            continue;
        }
        let len = std::fs::metadata(&blob).map(|m| m.len()).unwrap_or(0);
        std::fs::remove_file(&blob)?;
        removed.files += 1;
        // A Windows copy's bytes were counted already; a hard link shares them.
        removed.bytes += len;
    }
    Ok(removed)
}

/// The blobs the symlinks under `dir` resolve to.
fn in_use(dir: &Path) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => stack.push(p),
                Ok(m) if m.file_type().is_symlink() => {
                    if let Ok(t) = p.canonicalize() {
                        out.insert(t);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A repo cache with `files` as (snapshot, name, blob) and the blobs' bytes.
    fn cache(files: &[(&str, &str, &str)], blobs: &[(&str, usize)]) -> tempfile::TempDir {
        let td = tempfile::tempdir().unwrap();
        let m = td.path();
        std::fs::create_dir_all(m.join("blobs")).unwrap();
        for (sha, len) in blobs {
            std::fs::write(m.join("blobs").join(sha), vec![7u8; *len]).unwrap();
        }
        for (commit, name, sha) in files {
            let link = m.join("snapshots").join(commit).join(name);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            let depth = Path::new(name).components().count();
            let up = "../".repeat(depth + 1);
            symlink(format!("{up}blobs/{sha}"), &link).unwrap();
        }
        td
    }

    #[test]
    fn removes_the_link_and_its_blob() {
        let td = cache(&[("c1", "model-Q4.gguf", "aaa")], &[("aaa", 100)]);
        let r = remove_from_model_dir(td.path(), ["model-Q4.gguf"]).unwrap();
        assert_eq!(r, Removed { files: 2, bytes: 100 });
        assert!(!td.path().join("blobs/aaa").exists());
        assert!(!td.path().join("snapshots/c1/model-Q4.gguf").exists());
    }

    #[test]
    fn keeps_a_blob_another_snapshot_or_file_still_uses() {
        // The same bytes under two commits, and a second quant beside it.
        let td = cache(
            &[
                ("c1", "model-Q4.gguf", "aaa"),
                ("c2", "copy.gguf", "aaa"),
                ("c1", "model-Q8.gguf", "bbb"),
            ],
            &[("aaa", 100), ("bbb", 50)],
        );
        let r = remove_from_model_dir(td.path(), ["model-Q4.gguf"]).unwrap();
        assert_eq!(
            r,
            Removed { files: 1, bytes: 0 },
            "only the link: c2 still uses the blob"
        );
        assert!(td.path().join("blobs/aaa").exists());
        assert!(td.path().join("blobs/bbb").exists(), "the other quant is untouched");
    }

    #[test]
    fn every_shard_and_every_commit() {
        let td = cache(
            &[
                ("c1", "m-00001-of-00002.gguf", "s1"),
                ("c1", "m-00002-of-00002.gguf", "s2"),
                ("c2", "m-00001-of-00002.gguf", "s1"),
            ],
            &[("s1", 10), ("s2", 20)],
        );
        let r = remove_from_model_dir(td.path(), ["m-00001-of-00002.gguf", "m-00002-of-00002.gguf"]).unwrap();
        assert_eq!(r, Removed { files: 5, bytes: 30 });
    }

    #[test]
    fn never_leaves_the_repo_folder() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("victim.gguf"), b"x").unwrap();
        let td = cache(&[], &[]);
        // A link in the snapshot that points outside the cache.
        std::fs::create_dir_all(td.path().join("snapshots/c1")).unwrap();
        symlink(
            outside.path().join("victim.gguf"),
            td.path().join("snapshots/c1/model.gguf"),
        )
        .unwrap();
        let r = remove_from_model_dir(td.path(), ["model.gguf", "../../../victim.gguf"]).unwrap();
        assert_eq!(r.bytes, 0);
        assert!(
            outside.path().join("victim.gguf").exists(),
            "what it pointed at outside stays"
        );
    }

    #[test]
    fn a_missing_cache_is_nothing_to_do() {
        let td = tempfile::tempdir().unwrap();
        assert_eq!(
            remove_from_model_dir(&td.path().join("nope"), ["x.gguf"]).unwrap(),
            Removed::default()
        );
    }
}
