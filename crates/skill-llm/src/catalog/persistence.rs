// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Catalog persistence — load / save / merge / cache refresh.
//!
//! ## Format migration
//!
//! The persisted `llm_catalog.json` in `skill_dir` may be either:
//!
//! * **Legacy** — flat `"entries"` array (pre-refactor installs).
//! * **Normalized** — `"families"` map + slim `"models"` array (current).
//!
//! [`parse_catalog_json`] handles both transparently.  [`LlmCatalog::save`]
//! always writes the normalized form, so legacy files are auto-migrated on
//! the next save.

use super::types::*;
use crate::config::ModelDiscoveryConfig;
use std::path::{Path, PathBuf};

/// The bundled default catalog, embedded at compile time.
const BUNDLED_CATALOG_JSON: &str = include_str!("../../../../catalogs/llm_catalog.json");

/// Parse and return the bundled catalog.  Panics at startup (compile-time
/// guarantee) if `llm_catalog.json` contains invalid JSON.
fn bundled() -> LlmCatalog {
    #[allow(clippy::expect_used)]
    parse_catalog_json(BUNDLED_CATALOG_JSON)
        .expect("catalogs/llm_catalog.json is not valid JSON — fix it and recompile")
}

impl Default for LlmCatalog {
    /// Returns the bundled catalog with all states set to `NotDownloaded`.
    fn default() -> Self {
        bundled()
    }
}

/// Extension trait for pipe syntax (avoids a temporary binding).
trait Pipe: Sized {
    fn pipe<F, R>(self, f: F) -> R
    where
        F: FnOnce(Self) -> R,
    {
        f(self)
    }
}
impl<T> Pipe for T {}

/// Canonicalize a path for de-dup comparison, falling back to the path as-is
/// when it cannot be resolved (e.g. a symlink target that no longer exists).
fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// Short deterministic hash of an absolute path (first 8 hex of SHA-256).
fn short_path_hash(p: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(p.to_string_lossy().as_bytes());
    hex::encode(h.finalize())[..8].to_string()
}

/// Split `"name.gguf"` into `("name", ".gguf")`; no extension → `(name, "")`.
fn split_ext(filename: &str) -> (&str, &str) {
    match filename.rfind('.') {
        Some(i) => (&filename[..i], &filename[i..]),
        None => (filename, ""),
    }
}

impl LlmCatalog {
    /// Load the catalog for `skill_dir`.
    ///
    /// 1. Parse the bundled JSON as the authoritative list of known entries.
    /// 2. Try to read `skill_dir/llm_catalog.json` (persisted user state).
    ///    Accepts **both** the legacy flat format and the new normalized
    ///    format — old installs are migrated transparently.
    /// 3. Forward-merge:
    ///    - Copy download state / local_path / progress from persisted -> bundled.
    ///    - Append persisted entries that have no match in the bundle (custom
    ///      models the user added manually or via the file picker).
    /// 4. Probe the HF Hub cache for any entries not already `Downloaded`.
    pub fn load(skill_dir: &Path) -> Self {
        let bundle = bundled();

        let persisted: Option<LlmCatalog> = skill_dir
            .join(CATALOG_FILE)
            .pipe(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| parse_catalog_json(&s).ok());

        let mut cat = match persisted {
            None => bundle, // first run — use bundled directly
            Some(mut p) => {
                // Build a map from the persisted entries for fast lookup.
                let mut pmap: std::collections::HashMap<String, LlmModelEntry> =
                    p.entries.drain(..).map(|e| (e.filename.clone(), e)).collect();

                // Start from the bundle; apply persisted runtime state where available.
                let mut merged: Vec<LlmModelEntry> = bundle
                    .entries
                    .into_iter()
                    .map(|mut bundled_entry| {
                        if let Some(saved) = pmap.remove(&bundled_entry.filename) {
                            // Keep runtime fields from the persisted copy.
                            bundled_entry.local_path = saved.local_path;
                            bundled_entry.state = saved.state;
                            bundled_entry.status_msg = saved.status_msg;
                            bundled_entry.progress = saved.progress;
                        }
                        bundled_entry
                    })
                    .collect();

                // Append any leftover persisted entries (custom / manually-added).
                merged.extend(pmap.into_values());

                LlmCatalog {
                    entries: merged,
                    active_model: p.active_model,
                    active_mmproj: p.active_mmproj,
                }
            }
        };

        cat.refresh_cache();
        // Discovery is config-driven and orchestrated by the daemon (which owns
        // settings) via `apply_discovery` right after load — see
        // `skill-daemon-state`. `load()` itself stays offline/config-free.
        cat
    }

    /// Save the catalog (runtime state) to `skill_dir/llm_catalog.json`.
    ///
    /// Always writes the **normalized** format.  Any legacy flat file is
    /// replaced, completing the migration.
    ///
    /// Discovered-model entries (the live LM Studio / Ollama / … overlay) are
    /// **excluded** — they are recomputed from disk on every load via
    /// [`apply_discovery`](LlmCatalog::apply_discovery), so persisting them
    /// would only risk stale entries.
    pub fn save(&self, skill_dir: &Path) {
        let path = skill_dir.join(CATALOG_FILE);
        let persistable = LlmCatalog {
            entries: self.entries.iter().filter(|e| !e.is_discovered()).cloned().collect(),
            active_model: self.active_model.clone(),
            active_mmproj: self.active_mmproj.clone(),
        };
        let norm = persistable.deflate();
        if let Ok(json) = serde_json::to_string_pretty(&norm) {
            let _ = std::fs::write(path, json);
        }
    }

    /// Probe the HF Hub disk cache and update `local_path` / `state` for
    /// every entry that is not currently downloading.  Zero network I/O.
    ///
    /// Discovered entries (from LM Studio / Ollama / … — see [`apply_discovery`])
    /// are skipped: their `local_path` lives **outside** the HF Hub cache, so
    /// resolving them here would wipe the path and mark them `NotDownloaded`.
    ///
    /// [`apply_discovery`]: LlmCatalog::apply_discovery
    pub fn refresh_cache(&mut self) {
        for entry in &mut self.entries {
            if entry.state == DownloadState::Downloading || entry.is_discovered() {
                continue;
            }
            entry.local_path = entry.resolve_cached();
            entry.state = if entry.local_path.is_some() {
                DownloadState::Downloaded
            } else {
                DownloadState::NotDownloaded
            };
        }
    }

    /// Rebuild the **discovered-model overlay**: GGUFs that other local apps
    /// (LM Studio, Ollama, Lemonade, HF cache, …) already downloaded, surfaced
    /// as `Downloaded` catalog entries the engine can load by path.
    ///
    /// Idempotent and cheap to re-run — call it after load and on every catalog
    /// refresh. It drops the previous overlay, then appends a fresh scan
    /// (honoring `cfg`: enable flag, source allowlist, extra dirs),
    /// de-duplicating by canonical path (a model already in the catalog via the
    /// HF cache is not shown twice) and by `filename` key (collisions across
    /// sources get a short path-hash suffix so selection stays unambiguous).
    ///
    /// When `cfg.enabled == false` the scan yields nothing, so this simply
    /// clears any existing overlay.
    pub fn apply_discovery(&mut self, cfg: &ModelDiscoveryConfig) {
        use std::collections::HashSet;

        // 1. Drop any prior overlay (discovered entries are never persisted, but
        //    an older on-disk catalog may still carry some — strip those too).
        self.entries.retain(|e| !e.is_discovered());

        // 2. Paths & keys already represented by the rest of the catalog.
        let mut taken_paths: HashSet<PathBuf> = self
            .entries
            .iter()
            .filter_map(|e| e.local_path.as_ref().map(|p| canonical(p)))
            .collect();
        let mut taken_names: HashSet<String> = self.entries.iter().map(|e| e.filename.clone()).collect();

        // 3. Append fresh scan results, de-duplicated.
        for mut entry in super::discover::discover_local_models(cfg) {
            let Some(path) = entry.local_path.clone() else {
                continue;
            };
            let canon = canonical(&path);
            if !taken_paths.insert(canon) {
                continue; // same file already known (e.g. HF-cache dup)
            }
            if !taken_names.insert(entry.filename.clone()) {
                // Disambiguate a colliding key with a short, deterministic hash.
                let suffix = short_path_hash(&path);
                let (stem, ext) = split_ext(&entry.filename);
                entry.filename = format!("{stem}.{suffix}{ext}");
                taken_names.insert(entry.filename.clone());
            }
            self.entries.push(entry);
        }
    }

    /// If `active_model` is empty, pick the first downloaded recommended model.
    pub fn auto_select(&mut self) {
        if !self.active_model.is_empty() {
            return;
        }
        if let Some(e) = self
            .entries
            .iter()
            .find(|e| !e.is_mmproj() && e.recommended && e.state == DownloadState::Downloaded)
        {
            self.active_model = e.filename.clone();
        }
    }

    /// Active text model entry, regardless of download state.
    pub fn active_model_entry(&self) -> Option<&LlmModelEntry> {
        if self.active_model.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .find(|e| !e.is_mmproj() && e.filename == self.active_model)
    }

    /// Active mmproj entry, regardless of download state.
    pub fn active_mmproj_entry(&self) -> Option<&LlmModelEntry> {
        if self.active_mmproj.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .find(|e| e.is_mmproj() && e.filename == self.active_mmproj)
    }

    /// Local path of the active model if it is downloaded.
    pub fn active_model_path(&self) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|e| !e.is_mmproj() && e.filename == self.active_model && e.state == DownloadState::Downloaded)
            .and_then(|e| e.local_path.clone())
    }

    /// With no model selected, selects a downloaded one — a recommended one
    /// first, then the smallest — so Start has something to load; whether it
    /// did. A selection is never changed (issue #92: a chosen model that is
    /// not downloaded must not quietly load another).
    pub fn pick_downloaded(&mut self) -> bool {
        if !self.active_model.is_empty() {
            return false;
        }
        let best = self
            .entries
            .iter()
            .filter(|e| !e.is_mmproj() && e.state == DownloadState::Downloaded && e.local_path.is_some())
            .min_by(|a, b| {
                b.recommended
                    .cmp(&a.recommended)
                    .then(a.size_gb.partial_cmp(&b.size_gb).unwrap_or(std::cmp::Ordering::Equal))
            });
        match best {
            Some(e) => {
                self.active_model = e.filename.clone();
                true
            }
            None => false,
        }
    }

    /// The model file to load: the selected model when it is downloaded, else
    /// the configured `model_path`, but only when nothing is selected or that
    /// file *is* the selected model.
    ///
    /// A selected model that isn't downloaded must not quietly load some other
    /// file (issue #92: picking Qwen3.5 in the dropdown still loaded
    /// Qwen3-0.6B, because the old path was still in the saved config).
    pub fn model_path_to_load(&self, configured: Option<&std::path::Path>) -> Option<PathBuf> {
        if let Some(p) = self.active_model_path() {
            return Some(p);
        }
        let p = configured?;
        let is_selected =
            self.active_model.is_empty() || p.file_name().and_then(|n| n.to_str()) == Some(self.active_model.as_str());
        is_selected.then(|| p.to_path_buf())
    }

    /// Local path of the active mmproj if it is downloaded.
    pub fn active_mmproj_path(&self) -> Option<PathBuf> {
        if self.active_mmproj.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .find(|e| e.is_mmproj() && e.filename == self.active_mmproj && e.state == DownloadState::Downloaded)
            .and_then(|e| e.local_path.clone())
    }

    /// Whether the explicit mmproj selection matches the active text model.
    pub fn active_mmproj_matches_active_model(&self) -> bool {
        match (self.active_model_entry(), self.active_mmproj_entry()) {
            (Some(model), Some(mmproj)) => model.repo == mmproj.repo,
            _ => true,
        }
    }

    /// Best downloaded text model for a specific repo.
    pub fn best_downloaded_model_for_repo(&self, repo: &str) -> Option<&LlmModelEntry> {
        fn quant_rank(quant: &str) -> usize {
            let order = [
                "Q4_K_M", "Q4_0", "Q4_K_S", "Q4_K_L", "Q4_1", "Q5_K_M", "Q5_K_S", "Q5_K_L", "Q6_K", "Q6_K_L", "Q8_0",
                "IQ4_XS", "IQ4_NL", "Q3_K_M", "Q3_K_L", "Q3_K_XL", "Q3_K_S", "IQ3_M", "IQ3_XS", "IQ3_XXS", "Q2_K",
                "Q2_K_L", "IQ2_M", "IQ2_S", "IQ2_XS", "IQ2_XXS", "BF16", "F16", "F32",
            ];
            order
                .iter()
                .position(|candidate| candidate.eq_ignore_ascii_case(quant))
                .unwrap_or(order.len())
        }

        self.entries
            .iter()
            .filter(|e| !e.is_mmproj() && e.repo == repo && e.state == DownloadState::Downloaded)
            .min_by(|a, b| {
                (!a.recommended)
                    .cmp(&!b.recommended)
                    .then_with(|| a.advanced.cmp(&b.advanced))
                    .then_with(|| quant_rank(&a.quant).cmp(&quant_rank(&b.quant)))
                    .then_with(|| a.size_gb.total_cmp(&b.size_gb))
                    .then_with(|| a.filename.cmp(&b.filename))
            })
    }

    /// Best downloaded text model that can pair with a specific mmproj file.
    pub fn best_model_for_mmproj(&self, mmproj_filename: &str) -> Option<&LlmModelEntry> {
        let repo = self
            .entries
            .iter()
            .find(|e| e.is_mmproj() && e.filename == mmproj_filename)?
            .repo
            .clone();
        self.best_downloaded_model_for_repo(&repo)
    }

    /// Find the best downloaded mmproj for the currently active model.
    pub fn best_mmproj_for_active_model(&self) -> Option<&LlmModelEntry> {
        let active_repo = self.active_model_entry()?.repo.as_str();

        fn quant_rank(quant: &str) -> u8 {
            match quant.to_uppercase().as_str() {
                "BF16" => 0,
                "F16" => 1,
                _ => 2,
            }
        }

        self.entries
            .iter()
            .filter(|e| e.is_mmproj() && e.repo == active_repo && e.state == DownloadState::Downloaded)
            .min_by_key(|e| (!e.recommended as u8, quant_rank(&e.quant)))
    }

    /// Resolve the mmproj path for server start.
    ///
    /// When `autoload` is false, returns `None` so callers that only want
    /// text inference (validate, low-RAM machines) do not pull the vision
    /// projector. Explicit `LlmConfig.mmproj` is applied by the caller via
    /// `.or_else(|| config.mmproj.clone())`.
    ///
    /// When `autoload` is true, prefer the catalog's `active_mmproj`, else
    /// auto-pick the best mmproj for the active model.
    pub fn resolve_mmproj_path(&self, autoload: bool) -> Option<PathBuf> {
        if !autoload {
            return None;
        }
        if let path @ Some(_) = self.active_mmproj_path() {
            return path;
        }
        self.best_mmproj_for_active_model().and_then(|e| e.local_path.clone())
    }
}

#[cfg(test)]
mod model_path_tests {
    use super::*;
    use std::path::Path;

    /// Bundled catalog with the first two non-mmproj entries' filenames.
    fn catalog() -> (LlmCatalog, String, String) {
        let cat = LlmCatalog::default();
        let mut names = cat
            .entries
            .iter()
            .filter(|e| !e.is_mmproj())
            .map(|e| e.filename.clone());
        let a = names.next().expect("bundled model");
        let b = names.find(|n| *n != a).expect("second bundled model");
        (cat, a, b)
    }

    fn mark_downloaded(cat: &mut LlmCatalog, filename: &str, path: &Path) {
        let e = cat.entries.iter_mut().find(|e| e.filename == filename).unwrap();
        e.state = DownloadState::Downloaded;
        e.local_path = Some(path.to_path_buf());
    }

    #[test]
    fn a_downloaded_selection_wins_over_the_configured_path() {
        let (mut cat, a, b) = catalog();
        mark_downloaded(&mut cat, &a, Path::new("/models/a.gguf"));
        cat.active_model = a;
        let old = PathBuf::from(format!("/models/{b}"));
        assert_eq!(
            cat.model_path_to_load(Some(&old)),
            Some(PathBuf::from("/models/a.gguf"))
        );
    }

    /// Nothing selected: Start's pick is a downloaded model, which then
    /// loads; a selection is left alone; nothing downloaded, no pick.
    #[test]
    fn with_nothing_selected_a_downloaded_model_is_picked() {
        let (mut cat, a, b) = catalog();
        cat.active_model.clear();
        assert!(!cat.pick_downloaded(), "nothing downloaded");
        mark_downloaded(&mut cat, &b, Path::new("/models/b.gguf"));
        assert!(cat.pick_downloaded());
        assert_eq!(cat.active_model, b);
        assert_eq!(cat.model_path_to_load(None), Some(PathBuf::from("/models/b.gguf")));
        cat.active_model = a.clone();
        assert!(!cat.pick_downloaded(), "a choice is kept (#92)");
        assert_eq!(cat.active_model, a);
    }

    /// Issue #92: selecting a model that isn't downloaded loaded the old one.
    #[test]
    fn a_selection_that_isnt_downloaded_never_loads_another_model() {
        let (mut cat, a, b) = catalog();
        cat.active_model = a;
        let old = PathBuf::from(format!("/models/{b}"));
        assert_eq!(cat.model_path_to_load(Some(&old)), None);
    }

    #[test]
    fn the_configured_path_is_used_when_it_is_the_selection_or_nothing_is_selected() {
        let (mut cat, a, _) = catalog();
        let same = PathBuf::from(format!("/elsewhere/{a}"));
        cat.active_model = a;
        assert_eq!(cat.model_path_to_load(Some(&same)), Some(same.clone()));

        cat.active_model.clear();
        let any = PathBuf::from("/models/custom.gguf");
        assert_eq!(cat.model_path_to_load(Some(&any)), Some(any));
        assert_eq!(cat.model_path_to_load(None), None);
    }
}
