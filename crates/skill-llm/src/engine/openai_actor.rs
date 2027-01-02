// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! External OpenAI-compatible HTTP inference actor.
//!
//! Forwards [`InferRequest`]s to a user-configured OpenAI-compatible server
//! (such as Splash, oMLX, LM Studio, Ollama, or vLLM) so NeuroSkill can reuse
//! an already-running local model without loading a second copy into memory.
//!
//! Loopback addresses (`127.0.0.1`, `localhost`, `[::1]`) are allowed by
//! default. Non-loopback URLs are rejected unless `external_allow_remote` is
//! explicitly set to `true`.

use std::io::{BufRead, BufReader};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use super::logging::{LlmLogBuffer, LlmLogFile};
use super::protocol::{GenMetrics, GenParams, InferRequest, InferToken};
use crate::config::LlmConfig;
use crate::event::LlmEventEmitter;

/// Metadata probed from `GET {base_url}/models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteModelInfo {
    pub id: String,
    pub context_length: Option<usize>,
    pub vision: bool,
}

/// Normalize and validate an external OpenAI-compatible base URL.
///
/// Accepts URLs with or without a trailing `/v1` or `/` (e.g.
/// `http://127.0.0.1:8098` → `http://127.0.0.1:8098/v1`).
/// Rejects non-HTTP(S) schemes, userinfo (`user@host`), and non-loopback hosts
/// unless `allow_remote` is `true`.
pub fn normalize_base_url(raw: &str, allow_remote: bool) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("external_base_url is empty — set it to e.g. http://127.0.0.1:8098".into());
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .ok_or_else(|| format!("external_base_url must start with http:// or https:// (got '{trimmed}')"))?;

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(format!("external_base_url is missing a host (got '{trimmed}')"));
    }
    if authority.contains('@') {
        return Err("external_base_url must not contain userinfo (user@host)".into());
    }
    if !allow_remote && !is_loopback_authority(authority) {
        return Err(format!(
            "refusing non-loopback external_base_url '{trimmed}' — enable 'Allow remote server' \
             in Settings → LLM (or set external_allow_remote = true) if you trust that host"
        ));
    }

    if trimmed.ends_with("/v1") {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("{trimmed}/v1"))
    }
}

/// Return `true` only when `authority` (host or host:port) points to loopback.
fn is_loopback_authority(authority: &str) -> bool {
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((ipv6, remainder)) = after_bracket.split_once(']') else {
            return false;
        };
        if !remainder.is_empty() && !remainder.starts_with(':') {
            return false;
        }
        ipv6
    } else {
        authority.split(':').next().unwrap_or("")
    };

    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    false
}

/// Build an `ureq::Agent` with reasonable timeouts for local/remote servers.
fn build_agent(timeout: Duration) -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(timeout))
        .build();
    cfg.into()
}

fn apply_auth(
    req: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    api_key: Option<&str>,
) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    match api_key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) => req.header("Authorization", &format!("Bearer {key}")),
        None => req,
    }
}

fn apply_auth_with_body(
    req: ureq::RequestBuilder<ureq::typestate::WithBody>,
    api_key: Option<&str>,
) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
    match api_key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) => req.header("Authorization", &format!("Bearer {key}")),
        None => req,
    }
}

/// Probe `GET {base_url}/models` and return discovered model metadata.
pub fn probe_models(base_url: &str, api_key: Option<&str>) -> Result<Vec<RemoteModelInfo>, String> {
    let url = format!("{base_url}/models");
    let agent = build_agent(Duration::from_secs(8));
    let mut resp = apply_auth(agent.get(&url), api_key)
        .call()
        .map_err(|e| format!("could not reach {url}: {e}"))?;
    let body: Value = resp
        .body_mut()
        .read_json()
        .map_err(|e| format!("invalid JSON from {url}: {e}"))?;

    let models = body
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let context_length = m
                .get("context_length")
                .or_else(|| m.get("max_model_len"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let vision = m.get("vision").and_then(Value::as_bool) == Some(true)
                || m.get("input_modalities")
                    .and_then(Value::as_array)
                    .is_some_and(|mods| mods.iter().any(|v| v.as_str() == Some("image")));
            Some(RemoteModelInfo {
                id,
                context_length,
                vision,
            })
        })
        .collect();
    Ok(models)
}

/// Pick the active model metadata from a probe result and optional user override.
pub fn select_remote_model(
    models: &[RemoteModelInfo],
    requested: Option<&str>,
    ctx_override: Option<usize>,
    vision_override: bool,
) -> Result<RemoteModelInfo, String> {
    let wanted = requested.map(str::trim).filter(|s| !s.is_empty());
    let matched = match wanted {
        Some(name) => models.iter().find(|m| m.id == name).cloned().or_else(|| {
            // Allow explicitly configured model IDs even when `/models` doesn't list them.
            Some(RemoteModelInfo {
                id: name.to_string(),
                context_length: None,
                vision: false,
            })
        }),
        None => models.first().cloned(),
    };
    let mut info = matched.ok_or_else(|| {
        "external server returned no models from /v1/models — set external_model explicitly".to_string()
    })?;
    if let Some(ctx) = ctx_override.filter(|&n| n > 0) {
        info.context_length = Some(ctx);
    }
    if vision_override {
        info.vision = true;
    }
    Ok(info)
}

/// Convert raw messages + decoded image bytes into an OpenAI chat-completions body.
fn build_chat_body(model: &str, messages: &[Value], images: &[Vec<u8>], params: &GenParams, stream: bool) -> Value {
    let mut msgs = messages.to_vec();
    if !images.is_empty() {
        if let Some(last_user) = msgs
            .iter_mut()
            .rev()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        {
            let existing_text = match last_user.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            let mut parts = Vec::with_capacity(images.len() + 1);
            if !existing_text.is_empty() {
                parts.push(json!({ "type": "text", "text": existing_text }));
            }
            for bytes in images {
                let mime = sniff_image_mime(bytes);
                let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{mime};base64,{b64}") }
                }));
            }
            if let Some(obj) = last_user.as_object_mut() {
                obj.insert("content".into(), Value::Array(parts));
            }
        }
    }

    let mut body = json!({
        "model": model,
        "messages": msgs,
        "temperature": params.temperature,
        "top_p": params.top_p,
        "max_tokens": params.max_tokens,
        "stream": stream,
    });
    if stream {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if !params.stop.is_empty() {
        body["stop"] = json!(params.stop);
    }
    body
}

fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "image/png"
    }
}

/// Parse an OpenAI-compatible SSE stream and emit [`InferToken`]s.
///
/// Handles keepalive comments (`: ...`), blank lines, `delta.reasoning_content`
/// (wrapped in `<think>…</think>` unless `include_thinking` is `false`),
/// `delta.content`, optional `usage`, and the terminal `data: [DONE]` sentinel.
pub fn stream_sse<R: BufRead>(
    reader: R,
    token_tx: &tokio::sync::mpsc::UnboundedSender<InferToken>,
    n_ctx: usize,
    started: Instant,
    include_thinking: bool,
) -> Result<(), String> {
    let mut first_token_at: Option<Instant> = None;
    let mut in_think = false;
    let mut finish_reason = "stop".to_string();
    let mut prompt_tokens: usize = 0;
    let mut completion_tokens: usize = 0;
    let mut approx_chunks: usize = 0;

    let mut line = String::new();
    let mut reader = reader;
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("SSE read error: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        let Some(payload) = trimmed.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if payload == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(payload) else {
            continue;
        };

        if let Some(usage) = chunk.get("usage") {
            if let Some(pt) = usage.get("prompt_tokens").and_then(Value::as_u64) {
                prompt_tokens = pt as usize;
            }
            if let Some(ct) = usage.get("completion_tokens").and_then(Value::as_u64) {
                completion_tokens = ct as usize;
            }
        }

        let Some(choice) = chunk.get("choices").and_then(Value::as_array).and_then(|c| c.first()) else {
            continue;
        };
        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            if !fr.is_empty() {
                finish_reason = fr.to_string();
            }
        }
        let Some(delta) = choice.get("delta") else {
            continue;
        };

        if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
            if include_thinking && !reasoning.is_empty() {
                if first_token_at.is_none() {
                    first_token_at = Some(Instant::now());
                }
                if !in_think {
                    in_think = true;
                    let _ = token_tx.send(InferToken::Delta("<think>".into()));
                }
                approx_chunks += 1;
                let _ = token_tx.send(InferToken::Delta(reasoning.to_string()));
            }
        }

        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            if !content.is_empty() {
                if first_token_at.is_none() {
                    first_token_at = Some(Instant::now());
                }
                if in_think {
                    in_think = false;
                    let _ = token_tx.send(InferToken::Delta("</think>\n\n".into()));
                }
                approx_chunks += 1;
                let _ = token_tx.send(InferToken::Delta(content.to_string()));
            }
        }
    }

    if in_think {
        let _ = token_tx.send(InferToken::Delta("</think>\n\n".into()));
    }
    if completion_tokens == 0 {
        completion_tokens = approx_chunks;
    }

    let now = Instant::now();
    let prefill_ms = first_token_at.map_or_else(
        || started.elapsed().as_secs_f64() * 1000.0,
        |t| (t - started).as_secs_f64() * 1000.0,
    );
    let decode_secs = first_token_at.map_or(0.0, |t| (now - t).as_secs_f64());
    let prefill_tps = if prefill_ms > 0.0 && prompt_tokens > 0 {
        prompt_tokens as f64 / (prefill_ms / 1000.0)
    } else {
        0.0
    };
    let decode_tps = if decode_secs > 0.0 && completion_tokens > 1 {
        (completion_tokens - 1) as f64 / decode_secs
    } else {
        0.0
    };

    let _ = token_tx.send(InferToken::Done {
        finish_reason,
        prompt_tokens,
        completion_tokens,
        n_ctx,
        metrics: GenMetrics {
            prefill_ms,
            prefill_tps,
            decode_tps,
            kv_blocks: 0,
            kv_tokens: 0,
            kv_disk_bytes: 0,
        },
    });
    Ok(())
}

/// Actor loop forwarding [`InferRequest`]s to an external OpenAI-compatible server.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_actor(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<InferRequest>,
    base_url: String,
    model_info: RemoteModelInfo,
    config: LlmConfig,
    app: Arc<dyn LlmEventEmitter>,
    log_buf: LlmLogBuffer,
    log_path: Option<std::path::PathBuf>,
    ready_flag: Arc<AtomicBool>,
    n_ctx_flag: Arc<AtomicUsize>,
    vision_flag: Arc<AtomicBool>,
) {
    let log_file_handle: Option<LlmLogFile> = log_path.as_ref().and_then(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(p)
            .ok()
            .map(|f| Arc::new(Mutex::new(std::io::BufWriter::new(f))))
    });
    let log_file = log_file_handle.as_ref();

    let n_ctx = model_info.context_length.unwrap_or(0);
    n_ctx_flag.store(n_ctx, Ordering::Relaxed);
    vision_flag.store(model_info.vision, Ordering::Relaxed);
    ready_flag.store(true, Ordering::Relaxed);

    llm_milestone!(
        &app,
        &log_buf,
        log_file,
        "[openai-compat actor] ready — model={} url={} ctx={} vision={}",
        model_info.id,
        base_url,
        n_ctx,
        model_info.vision
    );
    app.emit_event(
        "llm:status",
        json!({
            "status": "running",
            "model": model_info.id,
            "n_ctx": n_ctx,
            "supports_vision": model_info.vision,
            "supports_tools": true,
        }),
    );

    let agent = build_agent(Duration::from_secs(300));
    let chat_url = format!("{base_url}/chat/completions");
    let api_key = config.external_api_key.as_deref();

    while let Some(req) = rx.blocking_recv() {
        match req {
            InferRequest::Health { result_tx } => {
                let _ = result_tx.send(true);
            }
            InferRequest::Generate {
                messages,
                images,
                params,
                token_tx,
            } => {
                let started = Instant::now();
                let include_thinking = params.thinking_budget != Some(0);
                let body = build_chat_body(&model_info.id, &messages, &images, &params, true);
                let _ = token_tx.send(InferToken::Status("prefill".into()));

                let resp = apply_auth_with_body(agent.post(&chat_url), api_key)
                    .header("Content-Type", "application/json")
                    .header("Accept", "text/event-stream")
                    .send_json(&body);

                match resp {
                    Ok(mut r) => {
                        let reader = BufReader::new(r.body_mut().as_reader());
                        if let Err(e) = stream_sse(reader, &token_tx, n_ctx, started, include_thinking) {
                            llm_warn!(&app, &log_buf, log_file, "[openai-compat] stream error: {e}");
                            let _ = token_tx.send(InferToken::Error(e));
                        }
                    }
                    Err(e) => {
                        let msg = format!("external LLM request to {chat_url} failed: {e}");
                        llm_error!(&app, &log_buf, log_file, "{msg}");
                        let _ = token_tx.send(InferToken::Error(msg));
                    }
                }
            }
            InferRequest::Complete {
                prompt,
                params,
                token_tx,
            } => {
                let started = Instant::now();
                let include_thinking = params.thinking_budget != Some(0);
                let messages = vec![json!({ "role": "user", "content": prompt })];
                let body = build_chat_body(&model_info.id, &messages, &[], &params, true);
                let _ = token_tx.send(InferToken::Status("prefill".into()));

                match apply_auth_with_body(agent.post(&chat_url), api_key)
                    .header("Content-Type", "application/json")
                    .header("Accept", "text/event-stream")
                    .send_json(&body)
                {
                    Ok(mut r) => {
                        let reader = BufReader::new(r.body_mut().as_reader());
                        if let Err(e) = stream_sse(reader, &token_tx, n_ctx, started, include_thinking) {
                            let _ = token_tx.send(InferToken::Error(e));
                        }
                    }
                    Err(e) => {
                        let _ = token_tx.send(InferToken::Error(format!(
                            "external LLM completion to {chat_url} failed: {e}"
                        )));
                    }
                }
            }
            InferRequest::Embed { result_tx, .. } => {
                let _ = result_tx.send(Err(anyhow::anyhow!(
                    "embeddings are not routed through the external OpenAI chat backend"
                )));
            }
            InferRequest::EmbedImage { result_tx, .. } => {
                let _ = result_tx.send(None);
            }
        }
    }

    ready_flag.store(false, Ordering::Relaxed);
    llm_milestone!(&app, &log_buf, log_file, "[openai-compat actor] stopped");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn normalize_base_url_appends_v1_and_allows_loopback() {
        assert_eq!(
            normalize_base_url("http://127.0.0.1:8098", false).unwrap(),
            "http://127.0.0.1:8098/v1"
        );
        assert_eq!(
            normalize_base_url("http://localhost:1234/v1/", false).unwrap(),
            "http://localhost:1234/v1"
        );
        assert_eq!(
            normalize_base_url("http://[::1]:8080", false).unwrap(),
            "http://[::1]:8080/v1"
        );
    }

    #[test]
    fn normalize_base_url_blocks_remote_and_spoofed_hosts_by_default() {
        for bad in [
            "",
            "ftp://127.0.0.1:8098",
            "http://example.com:8080",
            "http://localhost.evil.com:8080",
            "http://127.0.0.1.evil.com:8080",
            "http://user@127.0.0.1:8080",
        ] {
            assert!(normalize_base_url(bad, false).is_err(), "expected error for {bad}");
        }
        assert_eq!(
            normalize_base_url("https://llm.internal.example/v1", true).unwrap(),
            "https://llm.internal.example/v1"
        );
    }

    #[test]
    fn select_remote_model_respects_override_and_fallback() {
        let models = vec![RemoteModelInfo {
            id: "qwen4-35b-a3b-uncensored".into(),
            context_length: Some(1_048_576),
            vision: true,
        }];
        let first = select_remote_model(&models, None, None, false).unwrap();
        assert_eq!(first.id, "qwen4-35b-a3b-uncensored");
        assert!(first.vision);

        let overridden = select_remote_model(&models, Some("custom-model"), Some(16384), true).unwrap();
        assert_eq!(overridden.id, "custom-model");
        assert_eq!(overridden.context_length, Some(16384));
        assert!(overridden.vision);

        assert!(select_remote_model(&[], None, None, false).is_err());
    }

    #[test]
    fn stream_sse_handles_keepalives_reasoning_and_content() {
        let raw = "\
: splash-keepalive

data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}

data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Thinking\"},\"finish_reason\":null}]}

data: {\"choices\":[{\"delta\":{\"content\":\"PONG\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}

data: [DONE]
";
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        stream_sse(Cursor::new(raw), &tx, 8192, Instant::now(), true).unwrap();
        drop(tx);

        let mut text = String::new();
        let mut done = None;
        while let Some(tok) = rx.blocking_recv() {
            match tok {
                InferToken::Delta(s) => text.push_str(&s),
                InferToken::Done {
                    finish_reason,
                    prompt_tokens,
                    completion_tokens,
                    n_ctx,
                    ..
                } => done = Some((finish_reason, prompt_tokens, completion_tokens, n_ctx)),
                _ => {}
            }
        }
        assert_eq!(text, "<think>Thinking</think>\n\nPONG");
        assert_eq!(done, Some(("stop".into(), 10, 3, 8192)));
    }

    #[test]
    fn build_chat_body_attaches_images_as_data_urls() {
        let msgs = vec![json!({"role": "user", "content": "What is this?"})];
        let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3];
        let body = build_chat_body("qwen4", &msgs, &[png], &GenParams::default(), true);
        let parts = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["text"], "What is this?");
        assert!(parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert_eq!(body["stream"], true);
    }
}
