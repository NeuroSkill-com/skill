// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Auto-download Hugging Face weights for `rlx-tts-bench` engines on first use.
//!
//! Prefers single-file RLX packs when the Hub ships them:
//! [`.rlxp`](https://github.com/MIT-RLX/rlx/blob/main/docs/rlxp.md) (sidecars) →
//! [`.rlx`](https://github.com/MIT-RLX/rlx/blob/main/docs/rlx-bake.md) (bake) →
//! `.gguf` → loose directory snapshot. Materializes under `~/.skill/models/<engine>/`
//! and sets the `RLX_*_DIR` / bundle env vars bench adapters resolve via weight hints.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hf_hub::api::sync::ApiBuilder;

use crate::skill_dir;

/// Ensure weights for a bench engine id are on disk and env vars point at them.
///
/// `on_progress(label, downloaded, total)` is invoked around Hub fetches
/// (total may be 0 when unknown). No-op for engines handled elsewhere
/// (qwen3 / orpheus / kyutai / pocket-tts) or engines with no known Hub source.
pub fn ensure_bench_engine_weights(engine_id: &str) -> Result<()> {
    ensure_bench_engine_weights_with_progress(engine_id, |_, _, _| {})
}

/// Like [`ensure_bench_engine_weights`] with a progress callback.
pub fn ensure_bench_engine_weights_with_progress(
    engine_id: &str,
    mut on_progress: impl FnMut(&str, u64, u64),
) -> Result<()> {
    on_progress(&format!("Preparing {engine_id} weights…"), 0, 0);
    let result = ensure_bench_engine_weights_inner(engine_id);
    if result.is_ok() {
        on_progress(&format!("{engine_id} ready"), 1, 1);
    }
    result
}

fn ensure_bench_engine_weights_inner(engine_id: &str) -> Result<()> {
    match engine_id {
        "rlx-tts" => ensure_packed(
            "eugenehp/rlx-tts",
            &["rlx-tts.rlxp", "rlx-tts.rlx", "rlx-tts.gguf"],
            "models/rlx-tts",
            "RLX_TTS_BUNDLE",
        ),
        "sesame" => {
            ensure_repo_snapshot(
                "unsloth/csm-1b",
                "models/sesame",
                "RLX_SESAME_DIR",
                &["config.json", "model.safetensors"],
            )?;
            ensure_mimi()
        }
        "gepard" => ensure_repo_snapshot(
            "nineninesix/gepard-1.0",
            "models/gepard",
            "RLX_GEPARD_DIR",
            &["model.safetensors", "nano_dec_1.89kbps.safetensors"],
        ),
        "metavoice" => ensure_repo_snapshot(
            "metavoiceio/metavoice-1B-v0.1",
            "models/metavoice",
            "RLX_METAVOICE_DIR",
            &[],
        ),
        "voxtral-tts" | "voxtral" => {
            let dest = skill_dir().join("models/voxtral-tts");
            if ready(&dest, &["consolidated.safetensors", "tekken.json"]) {
                return set_env("RLX_VOXTRAL_TTS_DIR", &dest);
            }
            let mut files: Vec<&str> = vec!["params.json", "tekken.json", "consolidated.safetensors"];
            // Preset voice embeddings (best-effort; missing voices are non-fatal).
            let voice_names = ["neutral_female", "neutral_male", "cheerful_female", "cheerful_male"];
            let voice_rels: Vec<String> = voice_names.iter().map(|v| format!("voice_embedding/{v}.pt")).collect();
            for r in &voice_rels {
                files.push(r.as_str());
            }
            let _ = materialize_files(
                "mistralai/Voxtral-4B-TTS-2603",
                &files,
                &dest,
                "models/voxtral-tts/hf-cache",
                None,
            );
            if !ready(&dest, &["consolidated.safetensors", "tekken.json"]) {
                anyhow::bail!(
                    "voxtral-tts weights incomplete under {} (need consolidated.safetensors + tekken.json)",
                    dest.display()
                );
            }
            set_env("RLX_VOXTRAL_TTS_DIR", &dest)
        }
        // inflect: a local exported bundle only.
        _ => Ok(()),
    }
}

fn ensure_mimi() -> Result<()> {
    let dest = skill_dir().join("models/mimi");
    if ready(&dest, &["config.json", "model.safetensors"]) {
        return set_env("RLX_MIMI_DIR", &dest);
    }
    materialize_files(
        "kyutai/mimi",
        &["config.json", "model.safetensors", "preprocessor_config.json"],
        &dest,
        "models/mimi/hf-cache",
        None,
    )?;
    set_env("RLX_MIMI_DIR", &dest)
}

fn ensure_packed(repo: &str, filenames: &[&str], models_subdir: &str, env_key: &str) -> Result<()> {
    let dest_dir = skill_dir().join(models_subdir);
    // Already have any preferred pack on disk?
    for name in filenames {
        if dest_dir.join(name).is_file() {
            return set_env(env_key, &dest_dir);
        }
    }
    if let Ok(existing) = std::env::var(env_key) {
        let p = PathBuf::from(existing.trim());
        if filenames.iter().any(|n| p.join(n).is_file())
            || (p.is_file() && filenames.iter().any(|n| p.file_name().is_some_and(|f| f == *n)))
        {
            return Ok(());
        }
        // Loose dir with markers still OK (loader resolves .rlxp/.gguf inside).
        if p.is_dir() {
            return Ok(());
        }
    }
    std::fs::create_dir_all(&dest_dir).with_context(|| format!("create {}", dest_dir.display()))?;
    let cache = dest_dir.join("hf-cache");
    let mut last_err: Option<anyhow::Error> = None;
    for name in filenames {
        match fetch_hf_file(repo, name, &cache) {
            Ok(src) => {
                let dest = dest_dir.join(name);
                if src != dest {
                    std::fs::copy(&src, &dest)
                        .with_context(|| format!("copy {} → {}", src.display(), dest.display()))?;
                }
                tts_log!("tts", "downloaded {repo}/{name} → {}", dest.display());
                return set_env(env_key, &dest_dir);
            }
            Err(e) => {
                tts_log!("tts", "pack miss {repo}/{name}: {e:#}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no pack files {:?} in {repo}", filenames)))
}

fn ensure_repo_snapshot(repo: &str, models_subdir: &str, env_key: &str, markers: &[&str]) -> Result<()> {
    if let Ok(existing) = std::env::var(env_key) {
        let p = PathBuf::from(existing.trim());
        if ready(&p, markers) {
            return Ok(());
        }
    }
    let flat = skill_dir().join(models_subdir);
    if ready(&flat, markers) {
        return set_env(env_key, &flat);
    }
    let snap = download_repo_snapshot(repo, &format!("{models_subdir}/hf-cache"))?;
    if !markers.is_empty() && !ready(&snap, markers) {
        // Still point at the snapshot — some markers are optional (e.g. gepard nano_dec).
        tts_log!(
            "tts",
            "warning: {repo} snapshot at {} missing markers {markers:?}",
            snap.display()
        );
    }
    set_env(env_key, &snap)
}

fn download_repo_snapshot(repo_id: &str, cache_subdir: &str) -> Result<PathBuf> {
    let cache = skill_dir().join(cache_subdir);
    std::fs::create_dir_all(&cache).ok();
    let api = ApiBuilder::new()
        .with_cache_dir(cache)
        .build()
        .context("init hf-hub api")?;
    let repo = api.model(repo_id.to_string());
    let info = repo.info().with_context(|| format!("hf info for {repo_id}"))?;
    let mut snap: Option<PathBuf> = None;
    for sib in &info.siblings {
        let path = repo
            .get(&sib.rfilename)
            .with_context(|| format!("download {repo_id}/{}", sib.rfilename))?;
        if snap.is_none() {
            // Walk up until we leave nested paths — prefer root of snapshot.
            snap = Some(snapshot_root(&path, &sib.rfilename));
        }
    }
    snap.ok_or_else(|| anyhow::anyhow!("no files in {repo_id}"))
}

fn snapshot_root(file_path: &Path, rfilename: &str) -> PathBuf {
    let mut p = file_path.to_path_buf();
    let depth = Path::new(rfilename).components().count().saturating_sub(1);
    for _ in 0..depth {
        if let Some(parent) = p.parent() {
            p = parent.to_path_buf();
        }
    }
    p.parent().unwrap_or(&p).to_path_buf()
}

fn materialize_files(
    repo_id: &str,
    files: &[&str],
    dest_dir: &Path,
    cache_subdir: &str,
    rename: Option<&[(&str, &str)]>,
) -> Result<()> {
    std::fs::create_dir_all(dest_dir).with_context(|| format!("create {}", dest_dir.display()))?;
    let cache = skill_dir().join(cache_subdir);
    std::fs::create_dir_all(&cache).ok();
    let api = ApiBuilder::new()
        .with_cache_dir(cache)
        .build()
        .context("init hf-hub api")?;
    let repo = api.model(repo_id.to_string());
    let mut any = false;
    for f in files {
        let out_rel = rename
            .and_then(|pairs| pairs.iter().find(|(src, _)| src == f).map(|(_, d)| *d))
            .unwrap_or(f);
        let out = dest_dir.join(out_rel);
        if out.is_file() {
            any = true;
            continue;
        }
        match repo.get(f) {
            Ok(src) => {
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent).ok();
                }
                std::fs::copy(&src, &out).with_context(|| format!("copy {repo_id}/{f} → {}", out.display()))?;
                any = true;
            }
            Err(e) => {
                tts_log!("tts", "skip {repo_id}/{f}: {e:#}");
            }
        }
    }
    if !any {
        anyhow::bail!("could not download any files from {repo_id}");
    }
    Ok(())
}

fn fetch_hf_file(repo_id: &str, filename: &str, cache_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(cache_dir).ok();
    let api = ApiBuilder::new()
        .with_cache_dir(cache_dir.to_path_buf())
        .build()
        .context("init hf-hub api")?;
    api.model(repo_id.to_string())
        .get(filename)
        .with_context(|| format!("download {repo_id}/{filename}"))
}

fn ready(dir: &Path, markers: &[&str]) -> bool {
    if !dir.is_dir() && !dir.is_file() {
        return false;
    }
    if markers.is_empty() {
        return dir.is_dir();
    }
    markers.iter().any(|m| dir.join(m).is_file())
}

fn set_env(key: &str, path: &Path) -> Result<()> {
    // SAFETY: TTS worker is single-threaded during engine init.
    unsafe { std::env::set_var(key, path.as_os_str()) };
    Ok(())
}
