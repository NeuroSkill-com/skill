// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! RLX inference actor — processes [`InferRequest`]s on a dedicated OS thread.
//!
//! Owns a [`RlxTextRunner`] (which wraps `Box<dyn LmRunner>` from rlx-models)
//! and processes [`InferRequest`]s on a dedicated OS thread. Mirrors the
//! [`actor`](super::actor) module's event-loop shape so the rest of the
//! engine machinery (init, channels, status events) stays unchanged.
//!
//! Capabilities:
//!   * Generate / Complete — supported (text-only).
//!   * Embed                — not supported (returns an error).
//!   * EmbedImage           — not supported (returns `None`).
//!   * Health               — supported.
//!
//! Chat templating uses `rlx_models::run::auto_chat_template`, which loads
//! the Jinja chat template directly from the GGUF metadata. MiniCPM5 ships
//! an agent/tooling template that relies on Python-only Jinja helpers, so
//! that family uses a simplified ChatML template instead.

use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use serde_json::json;

use super::logging::{LlmLogBuffer, LlmLogFile};
use super::protocol::{InferRequest, InferToken};
use super::rlx_backend::RlxTextRunner;
use crate::config::LlmConfig;
use crate::event::LlmEventEmitter;

#[allow(clippy::too_many_arguments)]
pub(super) fn run_actor(
    mut rx: tokio::sync::mpsc::UnboundedReceiver<InferRequest>,
    config: LlmConfig,
    model_path: std::path::PathBuf,
    mmproj_path: Option<std::path::PathBuf>,
    app: Arc<dyn LlmEventEmitter>,
    log_buf: LlmLogBuffer,
    log_path: Option<std::path::PathBuf>,
    ready_flag: Arc<AtomicBool>,
    n_ctx_flag: Arc<std::sync::atomic::AtomicUsize>,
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

    llm_milestone!(
        &app,
        &log_buf,
        log_file,
        "[rlx-only actor] loading model: {}",
        model_path.display()
    );

    // Timed so a slow start is attributable: the runner build is rlx's, anything
    // between this and "ready" is ours. Without the split, "8s to load" sends you
    // reading the wrong crate.
    let t_load = std::time::Instant::now();
    let (mut runner, mut device) =
        match RlxTextRunner::load_with_mmproj_device(&model_path, mmproj_path.as_deref(), &config) {
            Ok(r) => r,
            Err(e) => {
                llm_error!(&app, &log_buf, log_file, "RLX runner load failed: {e}");
                app.emit_event(
                    "llm:status",
                    json!({"status":"stopped","error":format!("RLX load failed: {e}")}),
                );
                return;
            }
        };

    llm_info!(
        &app,
        &log_buf,
        log_file,
        "[rlx-only actor] runner built in {:.2?}",
        t_load.elapsed()
    );

    let supports_vision = runner.supports_multimodal();
    vision_flag.store(supports_vision, Ordering::Relaxed);
    // Report the context the runner was compiled for: `ctx_size` is only a
    // request (the auto ladder picks 16384; runners cap at RLX_MAX_SEQ_CAP and
    // the memory plan may go lower). Families skill doesn't size fall back to it.
    let n_ctx = runner
        .max_seq()
        .unwrap_or_else(|| config.ctx_size.unwrap_or(0) as usize);
    n_ctx_flag.store(n_ctx, Ordering::Relaxed);
    if let Some(requested) = config.ctx_size.filter(|&c| c as usize != n_ctx) {
        llm_info!(
            &app,
            &log_buf,
            log_file,
            "[rlx-only actor] context: compiled for {n_ctx} tokens (requested {requested})"
        );
    }

    let family = runner.family();
    let chat_template = resolve_chat_template(&model_path, family, &app, &log_buf, log_file);

    ready_flag.store(true, Ordering::Relaxed);
    let model_file = model_path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
    llm_milestone!(
        &app,
        &log_buf,
        log_file,
        "[rlx-only actor] ready — model={} family={}",
        model_file,
        family
    );
    app.emit_event(
        "llm:status",
        json!({
            "status": "running",
            "model": model_file,
            "runtime": "Rlx",
            "supports_vision": supports_vision,
            "supports_tools": true,
        }),
    );

    while let Some(req) = rx.blocking_recv() {
        match req {
            InferRequest::Health { result_tx } => {
                result_tx.send(true).ok();
            }

            InferRequest::Generate {
                messages,
                images,
                params,
                token_tx,
            } => {
                // VLM runners (qwen35 / qwen3-vl) split the prompt on a single
                // `<__media__>` marker and splice the vision embeddings there —
                // `assemble` ERRORS if the prompt has no marker. The chat template
                // renders text only, so inject exactly one marker into the current
                // (last user) turn when images are attached.
                let prompt = render_chat(&chat_template, &messages, !images.is_empty());
                let prompt = match prompt {
                    Ok(p) => p,
                    Err(e) => {
                        token_tx
                            .send(InferToken::Error(format!("chat template render failed: {e}")))
                            .ok();
                        continue;
                    }
                };
                llm_milestone!(
                    &app,
                    &log_buf,
                    log_file,
                    "chat request — {} messages, {} image(s), max_tokens={}",
                    messages.len(),
                    images.len(),
                    params.max_tokens
                );
                let err_tx = token_tx.clone();
                let retry_tx = token_tx.clone();
                let retry_params = params.clone();
                let t_request = std::time::Instant::now();
                let outcome = guard_panic(|| {
                    if !images.is_empty() {
                        if runner.supports_multimodal() {
                            runner.generate_multimodal(&prompt, &images, params, token_tx);
                        } else {
                            token_tx
                                .send(InferToken::Error(
                                    "RLX runtime: this model has no mmproj vision encoder \
                                     attached — load an mmproj GGUF or use a text-only model"
                                        .into(),
                                ))
                                .ok();
                        }
                    } else {
                        runner.generate(&prompt, params, token_tx);
                    }
                });
                if let Err(panic) = outcome {
                    // The device couldn't run this request (e.g. wgpu refusing a
                    // 16 GiB prefill buffer for a long prompt): move the model to
                    // the next device in the chain and try the request once more.
                    // Prefill fails before any token is sent, so nothing repeats.
                    let moved = images.is_empty()
                        && move_to_next_device(
                            &mut runner,
                            &mut device,
                            &model_path,
                            mmproj_path.as_deref(),
                            &config,
                            &panic,
                            (&app, &log_buf, log_file),
                        );
                    let retried = moved && guard_panic(|| runner.generate(&prompt, retry_params, retry_tx)).is_ok();
                    if !retried {
                        report_panic(&app, &log_buf, log_file, &err_tx, "generate", &panic);
                    }
                }
                // (`prompt=0`: an image prompt, whose length the runner keeps)
                match runner.take_last_turn() {
                    Some(t) => llm_milestone!(
                        &app,
                        &log_buf,
                        log_file,
                        "chat done in {:.2?} — prompt={} completion={} first_token={:.0}ms decode={:.1} tok/s",
                        t_request.elapsed(),
                        t.prompt_tokens,
                        t.completion_tokens,
                        t.first_token_ms,
                        t.decode_tps
                    ),
                    None => llm_milestone!(&app, &log_buf, log_file, "chat done in {:.2?}", t_request.elapsed()),
                }
            }

            InferRequest::Complete {
                prompt,
                params,
                token_tx,
            } => {
                llm_milestone!(
                    &app,
                    &log_buf,
                    log_file,
                    "completion request — max_tokens={}",
                    params.max_tokens
                );
                let err_tx = token_tx.clone();
                if let Err(panic) = guard_panic(|| runner.generate(&prompt, params, token_tx)) {
                    report_panic(&app, &log_buf, log_file, &err_tx, "completion", &panic);
                }
            }

            InferRequest::Embed { result_tx, .. } => {
                result_tx
                    .send(Err(anyhow::anyhow!(
                        "embeddings are not supported by the RLX-only actor"
                    )))
                    .ok();
            }

            InferRequest::EmbedImage { result_tx, .. } => {
                result_tx.send(None).ok();
            }
        }
    }

    drop(runner);
    llm_milestone!(&app, &log_buf, log_file, "[rlx-only actor] exiting — runner dropped");
    app.emit_event("llm:status", json!({"status":"stopped"}));
}

/// Run one inference call with a panic boundary, returning the panic message
/// instead of letting it unwind out of the actor thread.
///
/// Without this, a panic anywhere in a model kernel killed the actor thread
/// outright: the request's `token_tx` dropped with no `Error` token (so the
/// HTTP stream just ended), the `llm:status` "stopped" event never fired, and
/// the loop's exit log never ran — the server looked alive while every later
/// request hung on a channel nobody was reading. The reported symptom was a log
/// that stopped dead after `chat request — …` with no error at all.
///
/// Same shape as the TTS engine's guard around `synthesize` (skill-tts
/// `engines.rs`): third-party model code is allowed to panic, and the right
/// answer is an error on the request, not a dead service.
fn guard_panic<F: FnOnce()>(f: F) -> Result<(), String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| {
        if let Some(s) = p.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = p.downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        }
    })
}

/// Reload the model on the device after `device` in the chain (macOS Metal →
/// wgpu → CPU) because generation failed there. Returns whether it moved; the
/// new runner stays for later requests.
fn move_to_next_device(
    runner: &mut RlxTextRunner,
    device: &mut rlx::runtime::Device,
    model_path: &std::path::Path,
    mmproj: Option<&std::path::Path>,
    config: &LlmConfig,
    why: &str,
    (app, log_buf, log_file): (&Arc<dyn LlmEventEmitter>, &LlmLogBuffer, Option<&LlmLogFile>),
) -> bool {
    let Some(next) = skill_accel::next_after(*device) else {
        return false;
    };
    llm_info!(
        app,
        log_buf,
        log_file,
        "[rlx-only actor] generation failed on {} ({}); reloading on {}",
        device.as_arg(),
        why.lines().next().unwrap_or(""),
        next.as_arg()
    );
    match RlxTextRunner::load_with_mmproj_device(model_path, mmproj, &super::rlx_backend::config_on(config, next)) {
        Ok((r, d)) => {
            *runner = r;
            *device = d;
            true
        }
        Err(e) => {
            llm_error!(app, log_buf, log_file, "reload on {} failed: {e:#}", next.as_arg());
            false
        }
    }
}

/// Surface a caught panic on the request that caused it, and in the log.
///
/// The actor stays up. A panic here is request-shaped (a prompt length, an
/// image size, a `max_tokens` value) far more often than it is fatal to the
/// loaded model, so taking the whole server down with it costs the user their
/// loaded weights for what the next request may well survive. If it is in fact
/// fatal, every subsequent request now says so out loud instead of hanging.
fn report_panic(
    app: &Arc<dyn LlmEventEmitter>,
    log_buf: &LlmLogBuffer,
    log_file: Option<&LlmLogFile>,
    token_tx: &tokio::sync::mpsc::UnboundedSender<InferToken>,
    what: &str,
    panic: &str,
) {
    llm_error!(
        app,
        log_buf,
        log_file,
        "RLX {what} panicked: {panic} — request failed; actor still serving"
    );
    token_tx
        .send(InferToken::Error(format!("RLX {what} panicked: {panic}")))
        .ok();
}

/// MiniCPM5 GGUF metadata embeds a tool-agent Jinja template that calls
/// Python string methods (`startswith`, …) unsupported by minijinja. Use a
/// ChatML subset that matches plain chat + generation without tools.
/// Standard ChatML template (`<|im_start|>role\n…<|im_end|>`) with the GGUF's
/// bos/eos tokens. Used as a fallback for models whose GGUF omits an embedded
/// `chat_template` (Qwen3/3.5 GGUFs ship the im_start/im_end tokens but no Jinja
/// template) so we don't drop to a role:content concat that breaks EOS/turns.
pub(crate) fn chatml_template(model_path: &Path) -> anyhow::Result<rlx_models::run::ChatTemplate> {
    use rlx_models::run::ChatTemplate;
    let im_end = format!("<|{}|>", "im_end");
    // One uniform ChatML turn per message (role covers system/user/assistant).
    // NB: plain `{% %}` tags (no `-` strip) so the structural newlines after
    // `<|im_end|>` and `<|im_start|>assistant` survive — stripping them collapses
    // the turn/EOS framing and the model never stops (repeats past one answer).
    let source = format!(
        "{{% for m in messages %}}<|im_start|>{{{{ m.role }}}}\n{{{{ m.content }}}}{im_end}\n{{% endfor %}}{{% if add_generation_prompt %}}<|im_start|>assistant\n{{% endif %}}",
        im_end = im_end,
    );
    let mut tpl = ChatTemplate::from_source(source)?;
    if let Ok(gguf) = ChatTemplate::from_gguf(model_path) {
        tpl = tpl.with_tokens(
            gguf.bos_token().map(str::to_string),
            gguf.eos_token().map(str::to_string),
        );
    }
    Ok(tpl)
}

fn resolve_chat_template(
    model_path: &Path,
    family: &str,
    app: &Arc<dyn LlmEventEmitter>,
    log_buf: &LlmLogBuffer,
    log_file: Option<&LlmLogFile>,
) -> Option<rlx_models::run::ChatTemplate> {
    if family == "minicpm5" {
        match chatml_template(model_path) {
            Ok(t) => {
                llm_info!(
                    app,
                    log_buf,
                    log_file,
                    "MiniCPM5: using simplified ChatML template (GGUF agent template skipped)"
                );
                return Some(t);
            }
            Err(e) => {
                llm_warn!(
                    app,
                    log_buf,
                    log_file,
                    "MiniCPM5 chat template setup failed ({e}) — trying GGUF metadata"
                );
            }
        }
    }

    match rlx_models::run::auto_chat_template(model_path) {
        Ok(t) => Some(t),
        Err(e) => {
            // Qwen3/3.5 GGUFs carry the ChatML special tokens but no embedded Jinja
            // chat_template — without a template render_chat drops to a role:content
            // concat that lacks the `<|im_start|>assistant` / `<|im_end|>` framing,
            // so the model never emits its turn-ending EOS and repeats past one
            // answer. Fall back to a built-in ChatML template instead.
            if family.starts_with("qwen") {
                if let Ok(t) = chatml_template(model_path) {
                    llm_info!(
                        app,
                        log_buf,
                        log_file,
                        "{family}: GGUF has no chat_template ({e}) — using built-in ChatML"
                    );
                    return Some(t);
                }
            }
            llm_warn!(
                app,
                log_buf,
                log_file,
                "no chat template available ({e}) — falling back to simple role-tagged concat"
            );
            None
        }
    }
}

/// Render a list of `{"role","content"}` chat messages via the resolved
/// chat template. Falls back to a simple `"<role>: <content>\n"` concat
/// when no template was loaded.
pub(crate) fn render_chat(
    template: &Option<rlx_models::run::ChatTemplate>,
    messages: &[serde_json::Value],
    with_media: bool,
) -> anyhow::Result<String> {
    use rlx_models::run::ChatMessage;
    let mut msgs: Vec<ChatMessage> = messages
        .iter()
        .map(|m| {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
            // `content` may be a string or an array of parts; we
            // only join the textual parts (rlx is text-only here).
            let content = match m.get("content") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|p| {
                        if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                            Some(t.to_string())
                        } else {
                            p.as_str().map(|s| s.to_string())
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            ChatMessage { role, content }
        })
        .collect();
    // Place the single vision marker at the start of the current (last user)
    // turn — image before the question — unless one is already present. The VLM
    // runner replaces it with `<|vision_start|>…<|vision_end|>` + image embeds.
    if with_media && !msgs.iter().any(|m| m.content.contains(MEDIA_MARKER)) {
        if let Some(last_user) = msgs.iter_mut().rev().find(|m| m.role == "user") {
            last_user.content = format!("{MEDIA_MARKER}{}", last_user.content);
        }
    }
    if let Some(tpl) = template {
        tpl.render(&msgs, true).or_else(|_| simple_render_chat(&msgs))
    } else {
        simple_render_chat(&msgs)
    }
}

/// Vision placeholder the qwen35 / qwen3-vl runners split on to splice image
/// embeddings (their `MEDIA_MARKER`; not re-exported, kept in sync here).
const MEDIA_MARKER: &str = "<__media__>";

fn simple_render_chat(msgs: &[rlx_models::run::ChatMessage]) -> anyhow::Result<String> {
    let mut out = String::new();
    for m in msgs {
        out.push_str(&format!("{}: {}\n", m.role, m.content));
    }
    out.push_str("assistant: ");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Qwen3.5's tool-result branch, verbatim in shape: `loop.previtem` must be
    /// defined and a wrapped message must test true, or the `<|im_start|>user`
    /// opener is dropped and the model reads the result as its own turn.
    /// Runs without a GGUF.
    #[test]
    fn tool_result_opens_a_user_turn() {
        let source = "{%- for message in messages %}\
{%- if message.role == \"tool\" %}\
{%- if loop.previtem and loop.previtem.role != \"tool\" %}{{- '<|im_start|>user' }}{%- endif %}\
{{- '\\n<tool_response>\\n' }}{{- message.content }}{{- '\\n</tool_response><|im_end|>\\n' }}\
{%- else %}{{- '<|im_start|>' + message.role + '\\n' + message.content + '<|im_end|>\\n' }}{%- endif %}\
{%- endfor %}";
        let tpl = rlx_models::run::ChatTemplate::from_source(source).expect("compiles");
        let messages = vec![
            serde_json::json!({"role": "assistant", "content": "[Calling tool: date({})]"}),
            serde_json::json!({"role": "tool", "content": "{}"}),
        ];
        let prompt = render_chat(&Some(tpl), &messages, false).expect("render");
        assert!(
            prompt.contains("<|im_end|>\n<|im_start|>user\n<tool_response>\n{}"),
            "{prompt:?}"
        );
    }

    /// A tool round as the orchestrator builds it, rendered through the
    /// template the actor resolves for Qwen3.5. Skips without the GGUF
    /// (`QWEN35_GGUF`).
    #[test]
    fn qwen35_tool_round_renders_with_the_gguf_template() {
        let gguf = std::env::var("QWEN35_GGUF")
            .unwrap_or_else(|_| "/Volumes/FOUR/weights/Qwen3.5-0.8B-gguf/Qwen3.5-0.8B-Q4_K_M.gguf".into());
        let path = std::path::PathBuf::from(gguf);
        if !path.is_file() {
            eprintln!("skip: {} not found", path.display());
            return;
        }
        let app: Arc<dyn LlmEventEmitter> = Arc::new(crate::event::NoopEmitter);
        let log_buf = LlmLogBuffer::default();
        let tpl = resolve_chat_template(&path, "qwen35", &app, &log_buf, None);
        let messages = vec![
            serde_json::json!({"role": "system", "content": "You are helpful."}),
            serde_json::json!({"role": "user", "content": "What time is it?"}),
            serde_json::json!({"role": "assistant", "content": "[Calling tool: date({})]"}),
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "content": "{\"ok\":true,\"tool\":\"date\"}"}),
        ];
        let prompt = render_chat(&tpl, &messages, false).expect("render");
        assert!(prompt.contains("<|im_start|>assistant\n"), "{prompt}");
        assert!(
            !prompt.contains("\ntool: ") && !prompt.starts_with("system: "),
            "fell back to role concat: {prompt}"
        );
        assert!(
            prompt.contains("<|im_end|>\n<|im_start|>user\n<tool_response>\n"),
            "tool result must open its own user turn: {prompt}"
        );
    }
}
