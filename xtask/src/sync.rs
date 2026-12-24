// SPDX-License-Identifier: GPL-3.0-only
//! Generated files kept in sync with their sources:
//!
//!   sync readme        README's supported devices / models (from device.rs,
//!                      the English strings and catalogs/exg_catalog.json)
//!   sync llm-catalog   catalogs/llm_catalog.json against each repo's files on
//!                      Hugging Face (drops removed GGUFs, adds new ones)
//!   sync hf-downloads  catalogs/hf_downloads_cache.json (download counts)
//!
//! Each takes --check (exit 1 when out of date; hf-downloads only checks that
//! every catalog repo is cached) or --write.

use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::util::{self, read, read_json, to_json_pretty, write};

// ── HTTP (curl: preinstalled on every runner, no TLS stack to build) ────────

/// GET `url` as JSON, retrying 429/5xx and transport errors with backoff.
fn get_json(url: &str, headers: &[String], retries: u32) -> Result<Value> {
    let mut last = anyhow!("fetch failed for {url}");
    for attempt in 0..retries {
        let mut c = Command::new("curl");
        c.args(["-sS", "-L", "--max-time", "60", "-w", "\n%{http_code}"]);
        for h in headers {
            c.args(["-H", h]);
        }
        c.arg(url);
        match c.output() {
            Ok(o) if o.status.success() => {
                let body = String::from_utf8_lossy(&o.stdout);
                let (json, code) = body.rsplit_once('\n').unwrap_or((&body, "0"));
                let code: u16 = code.trim().parse().unwrap_or(0);
                if code == 429 || code >= 500 {
                    last = anyhow!("HTTP {code} for {url}");
                } else if !(200..300).contains(&code) {
                    bail!("HTTP {code} for {url}");
                } else {
                    return serde_json::from_str(json).map_err(|e| anyhow!("{url}: {e}"));
                }
            }
            Ok(o) => last = anyhow!("{url}: {}", String::from_utf8_lossy(&o.stderr).trim()),
            Err(e) => last = anyhow!("curl: {e}"),
        }
        if attempt + 1 < retries {
            std::thread::sleep(Duration::from_millis(500 * 2u64.pow(attempt)));
        }
    }
    Err(last)
}

/// Percent-encode a repo id, keeping `/`.
fn encode_path(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ── README ───────────────────────────────────────────────────────────────────

/// The `{ … }` bodies following each `marker` in `src`.
fn struct_blocks<'a>(src: &'a str, marker: &str) -> Vec<&'a str> {
    let mut out = vec![];
    let mut idx = 0;
    while let Some(start) = src[idx..].find(marker).map(|i| i + idx) {
        let Some(open) = src[start..].find('{').map(|i| i + start) else {
            break;
        };
        let mut depth = 0;
        let mut end = None;
        for (i, ch) in src[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { break };
        out.push(&src[open + 1..end]);
        idx = end + 1;
    }
    out
}

/// The `vec![ … ]` of `supported_companies()`, or all of device.rs.
fn companies_slice(rs: &str) -> &str {
    let Some(f) = rs.find("pub fn supported_companies()") else {
        return rs;
    };
    let Some(v) = rs[f..].find("vec![").map(|i| i + f) else {
        return rs;
    };
    let Some(open) = rs[v..].find('[').map(|i| i + v) else {
        return rs;
    };
    let mut depth = 0;
    for (i, ch) in rs[open..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return &rs[open + 1..open + i];
                }
            }
            _ => {}
        }
    }
    rs
}

fn i18n_map(src: &str) -> HashMap<String, String> {
    Regex::new(r#""([^"]+)"\s*:\s*"((?:\\.|[^"])*)","#)
        .unwrap()
        .captures_iter(src)
        .map(|c| {
            let raw = &c[2];
            let val = serde_json::from_str::<String>(&format!("\"{raw}\"")).unwrap_or_else(|_| raw.to_string());
            (c[1].to_string(), val)
        })
        .collect()
}

fn replace_between(content: &str, start: &str, end: &str, inner: &str) -> Result<String> {
    let re = Regex::new(&format!(r"(?s){}.*?{}", regex::escape(start), regex::escape(end))).unwrap();
    if !re.is_match(content) {
        bail!("Could not find marker block: {start} ... {end}");
    }
    Ok(re
        .replace(content, regex::NoExpand(&format!("{start}\n{inner}\n{end}")))
        .into_owned())
}

pub fn readme(args: Vec<String>) -> Result<()> {
    let check = args.iter().any(|a| a == "--check");
    let readme = read("README.md")?;
    let device_rs = read("crates/skill-data/src/device.rs")?;
    let names = i18n_map(&read("crates/skill-i18n/i18n/en/settings.ts")?);
    let exg = read_json("catalogs/exg_catalog.json")?;
    let name_of = |k: &str| names.get(k).cloned().unwrap_or_else(|| k.to_string());

    let company_key = Regex::new(r#"name_key:\s*"(settings\.supportedDevices\.company\.[^"]+)""#).unwrap();
    let device_block = Regex::new(r"SupportedDevice\s*\{([\s\S]*?)\}").unwrap();
    let device_key = Regex::new(r#"name_key:\s*"(settings\.supportedDevices\.device\.[^"]+)""#).unwrap();
    let ios_only = Regex::new(r"ios_only:\s*true").unwrap();
    let mut lines = vec![];
    for block in struct_blocks(companies_slice(&device_rs), "SupportedCompany") {
        let Some(ck) = company_key.captures(block) else {
            continue;
        };
        let mut devices = vec![];
        let mut any_ios = false;
        for d in device_block.captures_iter(block) {
            let Some(dk) = device_key.captures(&d[1]) else { continue };
            devices.push(name_of(&dk[1]));
            any_ios |= ios_only.is_match(&d[1]);
        }
        if !devices.is_empty() {
            lines.push(format!(
                "- **{}:** {}{}",
                name_of(&ck[1]),
                devices.join(", "),
                if any_ios { " *(iOS bridge only)*" } else { "" }
            ));
        }
    }
    lines.push(String::new());
    lines.push("Plus any compatible **LSL** source (e.g. BrainFlow, MATLAB, pylsl).".into());
    let models: Vec<String> = exg["families"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(_, f)| {
            format!(
                "- **{}** (`{}`)",
                f["name"].as_str().unwrap_or(""),
                f["repo"].as_str().unwrap_or("")
            )
        })
        .collect();
    let stamp = "<!-- Run: scripts/cli.sh sync readme -->";
    let next = replace_between(
        &readme,
        "<!-- AUTO-GENERATED:SUPPORTED_DEVICES:START -->",
        "<!-- AUTO-GENERATED:SUPPORTED_DEVICES:END -->",
        &format!("{stamp}\n{}", lines.join("\n")),
    )?;
    let next = replace_between(
        &next,
        "<!-- AUTO-GENERATED:SUPPORTED_MODELS:START -->",
        "<!-- AUTO-GENERATED:SUPPORTED_MODELS:END -->",
        &format!("{stamp}\n{}", models.join("\n")),
    )?;
    if check {
        if next != readme {
            eprintln!("README supported sections are out of date. Run: scripts/cli.sh sync readme");
            return Err(util::exit(1));
        }
        println!("README supported sections are up to date.");
        return Ok(());
    }
    write("README.md", next)?;
    println!("Updated README supported devices/models sections.");
    Ok(())
}

// ── LLM catalog ──────────────────────────────────────────────────────────────

const LLM_CATALOG: &str = "catalogs/llm_catalog.json";

/// One model with its family's fields, the shape the sync works on. `None`
/// fields were absent on disk and stay absent.
#[derive(Clone)]
struct Entry {
    repo: String,
    filename: String,
    remote_filename: Option<String>,
    quant: Option<Value>,
    size_gb: Option<Value>,
    description: Option<Value>,
    family_id: String,
    family_name: Option<Value>,
    family_desc: Option<Value>,
    tags: Value,
    is_mmproj: bool,
    mtp: Value,
    recommended: bool,
    advanced: bool,
    params_b: Value,
    max_context_length: Value,
    shard_files: Vec<Value>,
}

impl Entry {
    fn remote_key(&self) -> &str {
        self.remote_filename.as_deref().unwrap_or(&self.filename)
    }
}

fn inflate(cat: &Value) -> Result<Vec<Entry>> {
    if cat.get("entries").is_some() {
        bail!("{LLM_CATALOG} uses the legacy `entries` layout; expected families/models");
    }
    let mut out = vec![];
    for m in cat["models"].as_array().into_iter().flatten() {
        let fid = m["family"].as_str().unwrap_or("").to_string();
        let Some(fam) = cat["families"].get(&fid) else { continue };
        let opt = |v: &Value| (!v.is_null()).then(|| v.clone());
        let or = |v: &Value, d: Value| if v.is_null() { d } else { v.clone() };
        out.push(Entry {
            repo: m["repo"].as_str().or(fam["repo"].as_str()).unwrap_or("").to_string(),
            filename: m["filename"].as_str().unwrap_or("").to_string(),
            remote_filename: m["remote_filename"].as_str().map(String::from),
            quant: opt(&m["quant"]),
            size_gb: opt(&m["size_gb"]),
            description: opt(&m["description"]),
            family_id: fid,
            family_name: opt(&fam["name"]),
            family_desc: opt(&fam["description"]),
            tags: or(&fam["tags"], json!([])),
            is_mmproj: fam["is_mmproj"].as_bool().unwrap_or(false),
            mtp: or(&fam["mtp"], json!(false)),
            recommended: m["recommended"].as_bool().unwrap_or(false),
            advanced: m["advanced"].as_bool().unwrap_or(false),
            params_b: or(&fam["params_b"], json!(0)),
            max_context_length: or(&fam["max_context_length"], json!(0)),
            shard_files: m["shard_files"].as_array().cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

fn deflate(active_model: &Value, active_mmproj: &Value, entries: &[Entry]) -> Value {
    let mut families = Map::new();
    let mut models = vec![];
    for e in entries {
        if !families.contains_key(&e.family_id) {
            let mut f = Map::new();
            if let Some(v) = &e.family_name {
                f.insert("name".into(), v.clone());
            }
            if let Some(v) = &e.family_desc {
                f.insert("description".into(), v.clone());
            }
            f.insert("repo".into(), json!(e.repo));
            f.insert("tags".into(), e.tags.clone());
            f.insert("is_mmproj".into(), json!(e.is_mmproj));
            f.insert("mtp".into(), e.mtp.clone());
            f.insert("params_b".into(), e.params_b.clone());
            f.insert("max_context_length".into(), e.max_context_length.clone());
            families.insert(e.family_id.clone(), Value::Object(f));
        }
        let fam_repo = families[&e.family_id]["repo"].as_str().unwrap_or("").to_string();
        let mut m = Map::new();
        m.insert("family".into(), json!(e.family_id));
        m.insert("filename".into(), json!(e.filename));
        for (k, v) in [
            ("quant", &e.quant),
            ("size_gb", &e.size_gb),
            ("description", &e.description),
        ] {
            if let Some(v) = v {
                m.insert(k.into(), v.clone());
            }
        }
        if let Some(r) = &e.remote_filename {
            m.insert("remote_filename".into(), json!(r));
        }
        if e.repo != fam_repo {
            m.insert("repo".into(), json!(e.repo));
        }
        if e.recommended {
            m.insert("recommended".into(), json!(true));
        }
        if e.advanced {
            m.insert("advanced".into(), json!(true));
        }
        if !e.shard_files.is_empty() {
            m.insert("shard_files".into(), Value::Array(e.shard_files.clone()));
        }
        models.push(Value::Object(m));
    }
    let s = |v: &Value| if v.is_null() { json!("") } else { v.clone() };
    json!({ "active_model": s(active_model), "active_mmproj": s(active_mmproj), "families": families, "models": models })
}

fn infer_quant(filename: &str, is_mmproj: bool) -> String {
    let stem = Regex::new(r"(?i)\.gguf$").unwrap().replace(filename, "").into_owned();
    if is_mmproj {
        return Regex::new(r"(?i)-(bf16|f16|f32|q\d+_[0-9a-z]+(?:_[0-9a-z]+)?)$")
            .unwrap()
            .captures(&stem)
            .map(|c| c[1].to_uppercase())
            .unwrap_or_else(|| "MMPROJ".into());
    }
    Regex::new(r"(?i)-((?:IQ|Q)[A-Za-z0-9_]+|BF16|F16|F32)$")
        .unwrap()
        .captures(&stem)
        .map(|c| c[1].to_uppercase())
        .unwrap_or_else(|| "UNKNOWN".into())
}

fn infer_description(quant: &str, is_mmproj: bool, recommended: bool) -> String {
    if is_mmproj {
        return match quant {
            "BF16" if recommended => "Vision projector — BF16 (recommended)".into(),
            "BF16" => "Vision projector — BF16".into(),
            "F16" => "Vision projector — FP16".into(),
            "F32" => "Vision projector — FP32".into(),
            "MMPROJ" => "Vision projector".into(),
            q => format!("Vision projector — {q}"),
        };
    }
    match quant {
        "Q4_K_M" if recommended => "Recommended — best quality/size tradeoff".into(),
        "Q4_K_M" => "Balanced 4-bit quant".into(),
        "Q4_0" => "Legacy 4-bit quant".into(),
        "Q2_K" => "Ultra-compressed; lowest quality".into(),
        "Q6_K" => "Near-lossless quality".into(),
        "Q8_0" => "Effectively lossless 8-bit".into(),
        "F16" | "BF16" => "Full precision weights".into(),
        q => format!("{q} quant"),
    }
}

fn quant_rank(quant: &str, is_mmproj: bool) -> usize {
    const MMPROJ: &[&str] = &["BF16", "F16", "F32"];
    const QUANTS: &[&str] = &[
        "IQ1_S", "IQ1_M", "IQ2_XXS", "IQ2_XS", "IQ2_S", "IQ2_M", "Q2_K", "Q2_K_L", "IQ3_XXS", "IQ3_XS", "Q3_K_S",
        "IQ3_M", "Q3_K_M", "Q3_K_L", "Q3_K_XL", "IQ4_XS", "IQ4_NL", "Q4_0", "Q4_1", "Q4_K_S", "Q4_K_M", "Q4_K_L",
        "Q5_K_S", "Q5_K_M", "Q5_K_L", "Q6_K", "Q6_K_L", "Q8_0", "F16", "BF16", "F32",
    ];
    let order = if is_mmproj { MMPROJ } else { QUANTS };
    order.iter().position(|q| *q == quant).unwrap_or(usize::MAX)
}

/// A new file found on Hugging Face, modelled on the family's first model. A
/// curated recommended pick is never joined by an auto-picked second one.
fn added_entry(filename: &str, size: Option<f64>, template: &Entry, recommended_kinds: &mut HashSet<bool>) -> Entry {
    let is_mmproj = filename.to_lowercase().contains("mmproj");
    let quant = infer_quant(filename, is_mmproj);
    let size_gb = match size {
        Some(b) => json!(((b / 1024f64.powi(3)) * 100.0).round() / 100.0),
        None => template.size_gb.clone().unwrap_or(Value::Null),
    };
    let recommended =
        (if is_mmproj { quant == "BF16" } else { quant == "Q4_K_M" }) && !recommended_kinds.contains(&is_mmproj);
    if recommended {
        recommended_kinds.insert(is_mmproj);
    }
    let advanced = if is_mmproj {
        quant == "F32"
    } else {
        !recommended && !["Q4_0", "Q4_1", "Q4_K_M", "Q4_K_S", "Q4_K_L"].contains(&quant.as_str())
    };
    Entry {
        repo: template.repo.clone(),
        filename: filename.to_string(),
        remote_filename: None,
        description: Some(json!(infer_description(&quant, is_mmproj, recommended))),
        quant: Some(json!(quant)),
        size_gb: Some(size_gb),
        family_id: template.family_id.clone(),
        family_name: if is_mmproj {
            Some(json!(""))
        } else {
            template.family_name.clone()
        },
        family_desc: if is_mmproj {
            Some(json!(""))
        } else {
            template.family_desc.clone()
        },
        tags: if is_mmproj {
            json!(["vision", "multimodal"])
        } else {
            template.tags.clone()
        },
        is_mmproj,
        mtp: json!(false),
        recommended,
        advanced,
        params_b: json!(0),
        max_context_length: json!(0),
        shard_files: vec![],
    }
}

pub fn llm_catalog(args: Vec<String>) -> Result<()> {
    let write_mode = args.iter().any(|a| a == "--write");
    let verbose = args.iter().any(|a| a == "--verbose");
    let log = |m: String| {
        if verbose {
            println!("{m}");
        }
    };
    let on_disk = read_json(LLM_CATALOG)?;
    let entries = inflate(&on_disk)?;
    if entries.is_empty() {
        bail!("llm_catalog.json has no model entries (expected families/models)");
    }
    let mut repos: Vec<String> = vec![];
    for e in &entries {
        if !repos.contains(&e.repo) {
            repos.push(e.repo.clone());
        }
    }
    let mut removed: HashSet<(String, String)> = HashSet::new();
    let mut additions: HashMap<String, Vec<Entry>> = HashMap::new();
    let mut failed = vec![];
    let old_upload = Regex::new(r"(?i)[_-]old\.gguf$").unwrap();
    for repo in &repos {
        let existing: Vec<&Entry> = entries.iter().filter(|e| &e.repo == repo).collect();
        // Without blobs=true siblings carry no `size`, and every added entry
        // silently inherited its template's size.
        let url = format!(
            "https://huggingface.co/api/models/{}?expand%5B%5D=siblings&blobs=true",
            encode_path(repo)
        );
        let siblings = match get_json(
            &url,
            &[
                "accept: application/json".into(),
                "user-agent: skill-sync-llm-catalog/1.0".into(),
            ],
            1,
        ) {
            Ok(v) => v["siblings"].as_array().cloned().unwrap_or_default(),
            Err(e) => {
                log(format!("warn: failed to fetch {repo}: {e}"));
                failed.push(repo.clone());
                continue;
            }
        };
        let sizes: HashMap<String, Option<f64>> = siblings
            .iter()
            .filter_map(|s| Some((s["rfilename"].as_str()?.to_string(), s["size"].as_f64())))
            .collect();
        let mut remote: Vec<String> = siblings
            .iter()
            .filter_map(|s| s["rfilename"].as_str())
            .filter(|n| {
                let l = n.to_lowercase();
                // root GGUFs only; not imatrix data or superseded `…_Old.gguf` uploads
                l.ends_with(".gguf") && !n.contains('/') && !l.contains("imatrix") && !old_upload.is_match(n)
            })
            .map(String::from)
            .collect();
        let mut seen = HashSet::new();
        remote.retain(|n| seen.insert(n.clone()));
        let remote_set: HashSet<&str> = remote.iter().map(String::as_str).collect();
        for e in &existing {
            // Sharded / subdir entries: the root listing does not include them.
            if !e.shard_files.is_empty() || e.remote_key().contains('/') {
                continue;
            }
            if !remote_set.contains(e.remote_key()) {
                removed.insert((e.repo.clone(), e.filename.clone()));
            }
        }
        let template = existing.iter().find(|e| !e.is_mmproj).unwrap_or(&existing[0]);
        let mut kinds: HashSet<bool> = existing
            .iter()
            .filter(|e| e.recommended)
            .map(|e| e.filename.to_lowercase().contains("mmproj"))
            .collect();
        let names: HashSet<&str> = existing
            .iter()
            .flat_map(|e| [e.filename.as_str(), e.remote_key()])
            .collect();
        let mut new: Vec<Entry> = remote
            .iter()
            .filter(|f| !names.contains(f.as_str()))
            .map(|f| added_entry(f, sizes.get(f).copied().flatten(), template, &mut kinds))
            .collect();
        new.sort_by(|a, b| {
            a.is_mmproj.cmp(&b.is_mmproj).then_with(|| {
                let qa = quant_rank(a.quant.as_ref().and_then(Value::as_str).unwrap_or(""), a.is_mmproj);
                let qb = quant_rank(b.quant.as_ref().and_then(Value::as_str).unwrap_or(""), b.is_mmproj);
                qa.cmp(&qb).then_with(|| a.filename.cmp(&b.filename))
            })
        });
        additions.insert(repo.clone(), new);
    }

    let (mut added, mut dropped) = (0, 0);
    let mut merged = vec![];
    for repo in &repos {
        for e in entries.iter().filter(|e| &e.repo == repo) {
            if removed.contains(&(e.repo.clone(), e.filename.clone())) {
                dropped += 1;
                log(format!("remove {}/{}", e.repo, e.filename));
            } else {
                merged.push(e.clone());
            }
        }
        for e in additions.remove(repo).unwrap_or_default() {
            log(format!("add {}/{}", e.repo, e.filename));
            merged.push(e);
            added += 1;
        }
    }
    // A projector whose family has no text model left goes too.
    let text_families: HashSet<String> = merged
        .iter()
        .filter(|e| !e.is_mmproj)
        .map(|e| e.family_id.clone())
        .collect();
    let before = merged.len();
    merged.retain(|e| !e.is_mmproj || text_families.contains(&e.family_id));
    dropped += before - merged.len();

    let next = deflate(&on_disk["active_model"], &on_disk["active_mmproj"], &merged);
    log(format!("checked repos: {}", repos.len() - failed.len()));
    log(format!("added: {added}, removed: {dropped}"));
    if !failed.is_empty() {
        log(format!("repos with fetch errors: {}", failed.len()));
    }
    if to_json_pretty(&next) == to_json_pretty(&on_disk) {
        log("catalog is up to date".into());
        return Ok(());
    }
    if !write_mode {
        log("catalog needs updates (run with --write to apply changes)".into());
        return Err(util::exit(1));
    }
    write(LLM_CATALOG, format!("{}\n", to_json_pretty(&next)))?;
    log("catalog updated".into());
    Ok(())
}

// ── HF downloads cache ───────────────────────────────────────────────────────

const HF_CACHE: &str = "catalogs/hf_downloads_cache.json";

fn env_num(k: &str, default: f64) -> f64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Every unique `repo` in the catalog, sorted.
fn catalog_repos() -> Result<Vec<String>> {
    let cat = read_json(LLM_CATALOG)?;
    let mut repos: Vec<String> = cat["families"]
        .as_object()
        .into_iter()
        .flat_map(|f| f.values())
        .chain(cat["models"].as_array().into_iter().flatten())
        .chain(cat["entries"].as_array().into_iter().flatten())
        .filter_map(|x| x["repo"].as_str().filter(|r| !r.is_empty()).map(String::from))
        .collect();
    repos.sort();
    repos.dedup();
    Ok(repos)
}

/// Refresh (--write) or check (--check, the default) the Hugging Face download
/// counts used to sort the catalog offline: every catalog repo, plus the most
/// downloaded mlx-community models.
pub fn hf_downloads(args: Vec<String>) -> Result<()> {
    let write_mode = args.iter().any(|a| a == "--write");
    let verbose = args.iter().any(|a| a == "--verbose");
    if !write_mode {
        return hf_check();
    }
    let endpoint = std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into());
    let endpoint = endpoint.trim_end_matches('/').to_string();
    let token = std::env::var("HF_TOKEN")
        .or_else(|_| std::env::var("HUGGING_FACE_HUB_TOKEN"))
        .unwrap_or_default();
    let mut headers = vec![
        "accept: application/json".to_string(),
        "user-agent: neuroskill-hf-downloads-cache/1.0".into(),
    ];
    if !token.is_empty() {
        headers.push(format!("authorization: Bearer {token}"));
    }
    let concurrency = env_num("HF_DOWNLOADS_CONCURRENCY", if token.is_empty() { 4.0 } else { 8.0 }).max(1.0) as usize;
    let mlx_top = env_num("HF_DOWNLOADS_MLX_TOP", 100.0) as usize;

    let repos = catalog_repos()?;
    println!(
        "hf-downloads-cache: fetching {} catalog repos (concurrency={concurrency})…",
        repos.len()
    );
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(String, Result<Value>)>> = Mutex::new(vec![]);
    std::thread::scope(|s| {
        for _ in 0..concurrency.min(repos.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(repo) = repos.get(i) else { break };
                let r = get_json(&format!("{endpoint}/api/models/{}", encode_path(repo)), &headers, 3).map(|j| {
                    let author = j["author"].as_str().map(String::from).unwrap_or_else(|| repo.split('/').next().unwrap_or("").into());
                    json!({ "downloads": j["downloads"].as_f64().unwrap_or(0.0), "likes": j["likes"].as_f64().unwrap_or(0.0), "author": author })
                });
                if verbose {
                    if let Ok(m) = &r {
                        println!("  {repo}: {} downloads", m["downloads"]);
                    }
                }
                if token.is_empty() {
                    std::thread::sleep(Duration::from_millis(50)); // polite without a token
                }
                results.lock().unwrap().push((repo.clone(), r));
            });
        }
    });
    let mut repo_map: Map<String, Value> = Map::new();
    let mut failures = vec![];
    for (repo, r) in results.into_inner().unwrap() {
        match r {
            Ok(m) => {
                repo_map.insert(repo, m);
            }
            Err(e) => {
                eprintln!("warn: {repo}: {e}");
                failures.push(repo);
            }
        }
    }
    failures.sort();

    println!("hf-downloads-cache: crawling top {mlx_top} mlx-community models by downloads…");
    let mut top: Vec<Value> = vec![];
    match get_json(
        &format!("{endpoint}/api/models?author=mlx-community&sort=downloads&direction=-1&limit={mlx_top}"),
        &headers,
        3,
    ) {
        Ok(v) => {
            for m in v.as_array().into_iter().flatten() {
                let Some(id) = m["id"].as_str().filter(|i| i.contains('/')) else {
                    continue;
                };
                let row = json!({ "repo": id, "downloads": m["downloads"].as_f64().unwrap_or(0.0), "likes": m["likes"].as_f64().unwrap_or(0.0) });
                // Don't overwrite a fresher per-repo fetch.
                if !repo_map.contains_key(id) {
                    repo_map.insert(
                        id.to_string(),
                        json!({ "downloads": row["downloads"], "likes": row["likes"], "author": "mlx-community" }),
                    );
                }
                top.push(row);
            }
            if verbose {
                println!("  mlx-community top: {} models", top.len());
            }
        }
        Err(e) => eprintln!("warn: mlx-community crawl failed: {e}"),
    }
    top.sort_by(|a, b| {
        b["downloads"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["downloads"].as_f64().unwrap_or(0.0))
    });
    repo_map.sort_keys();
    let cache = json!({
        "updated_at": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "source": "huggingface",
        "endpoint": endpoint,
        "catalog_repos": repos.len(),
        "fetched_repos": repo_map.len(),
        "failures": failures,
        "repos": repo_map,
        "mlx_community_top": top,
    });
    write(HF_CACHE, format!("{}\n", to_json_pretty(&cache)))?;
    let n_fail = cache["failures"].as_array().map_or(0, Vec::len);
    println!(
        "hf-downloads-cache: wrote {HF_CACHE} ({} repos, {} mlx top{})",
        cache["fetched_repos"],
        cache["mlx_community_top"].as_array().map_or(0, Vec::len),
        if n_fail > 0 {
            format!(", {n_fail} failures")
        } else {
            String::new()
        }
    );
    if n_fail > 0 && n_fail == repos.len() {
        return Err(util::exit(1));
    }
    Ok(())
}

fn hf_check() -> Result<()> {
    let stale_days = env_num("HF_DOWNLOADS_STALE_DAYS", 14.0);
    let Ok(existing) = read_json(HF_CACHE) else {
        eprintln!("hf-downloads-cache: missing {HF_CACHE}");
        eprintln!("  run: scripts/cli.sh sync hf-downloads");
        return Err(util::exit(1));
    };
    let repos = catalog_repos()?;
    let cached = existing["repos"].as_object();
    let missing: Vec<&String> = repos
        .iter()
        .filter(|r| !cached.is_some_and(|c| c.contains_key(*r)))
        .collect();
    let updated = existing["updated_at"].as_str();
    let age_days = updated
        .and_then(|u| chrono::DateTime::parse_from_rfc3339(u).ok())
        .map(|t| (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_seconds() as f64 / 86_400.0)
        .unwrap_or(f64::INFINITY);
    println!(
        "hf-downloads-cache: {} repos, updated {} ({age_days:.1}d ago)",
        cached.map_or(0, Map::len),
        updated.unwrap_or("unknown")
    );
    let mut bad = false;
    if !missing.is_empty() {
        let list: Vec<String> = missing.iter().map(|r| format!("  - {r}")).collect();
        eprintln!(
            "hf-downloads-cache: {} catalog repo(s) missing from cache:\n{}",
            missing.len(),
            list.join("\n")
        );
        eprintln!("  run: scripts/cli.sh sync hf-downloads");
        bad = true;
    }
    if age_days > stale_days {
        eprintln!(
            "hf-downloads-cache: stale (>{stale_days}d). Consider refreshing with scripts/cli.sh sync hf-downloads"
        );
    }
    if bad {
        return Err(util::exit(1));
    }
    println!("hf-downloads-cache: ok");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quants() {
        assert_eq!(infer_quant("Qwen3.5-0.8B-Q4_K_M.gguf", false), "Q4_K_M");
        assert_eq!(infer_quant("model-bf16.gguf", false), "BF16");
        assert_eq!(infer_quant("weird.gguf", false), "UNKNOWN");
        assert_eq!(infer_quant("mmproj-x-f16.gguf", true), "F16");
        assert_eq!(infer_quant("mmproj-x.gguf", true), "MMPROJ");
        assert!(quant_rank("Q2_K", false) < quant_rank("Q8_0", false));
        assert_eq!(quant_rank("?", false), usize::MAX);
    }

    #[test]
    fn catalog_round_trips() {
        let cat = read_json(util::root().join(LLM_CATALOG)).unwrap();
        let back = deflate(&cat["active_model"], &cat["active_mmproj"], &inflate(&cat).unwrap());
        assert_eq!(to_json_pretty(&back), to_json_pretty(&cat));
    }

    #[test]
    fn marker_blocks() {
        let r = replace_between(
            "a\n<!-- S -->\nold\n<!-- E -->\nb",
            "<!-- S -->",
            "<!-- E -->",
            "new $1",
        )
        .unwrap();
        assert_eq!(r, "a\n<!-- S -->\nnew $1\n<!-- E -->\nb");
    }
}
