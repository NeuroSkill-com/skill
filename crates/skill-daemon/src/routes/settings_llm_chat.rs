// SPDX-License-Identifier: GPL-3.0-only
//! LLM chat/completions/image/OCR handlers.

use axum::{extract::State, Json};
use base64::Engine as _;
#[cfg(feature = "llm")]
use tokio_stream::StreamExt as _;

use crate::{
    routes::settings::{
        ChatCompletionsRequest, ChatIdRequest, ChatRenameRequest, ChatSaveMessageRequest, ChatSaveToolCallsRequest,
        ChatSessionParamsRequest, ChatSessionResponse, LlmImageRequest, ToolCancelRequest,
    },
    state::AppState,
};

/// Largest byte offset `<= buf.len() - back` that lands on a UTF-8 char
/// boundary. The streaming `<think>` splitter holds back the last `back` bytes
/// of `buf` (a possible partial `<think>`/`</think>` tag split across deltas)
/// before flushing the rest; slicing at a raw `len - back` offset panics when
/// that offset falls inside a multi-byte character (CJK, emoji), so we floor it.
/// Tags are ASCII, so flooring never hides a real partial tag.
#[cfg(feature = "llm")]
fn flush_boundary(buf: &str, back: usize) -> usize {
    let mut safe = buf.len().saturating_sub(back);
    while safe > 0 && !buf.is_char_boundary(safe) {
        safe -= 1;
    }
    safe
}

/// A piece of streamed model output, routed by `<think>` tags.
#[derive(Debug, PartialEq, Eq)]
#[cfg(feature = "llm")]
enum ThinkPart {
    Reasoning(String),
    Content(String),
}

/// Append `delta` to `buf`, then split off any now-emittable reasoning/content,
/// tracking `<think>...</think>` state in `in_think`. A possible partial tag (and
/// any trailing multi-byte char) is held back in `buf` for the next delta; every
/// slice goes through [`flush_boundary`], so a CJK/emoji char split across deltas
/// is never sliced mid-byte — the daemon aborts on ANY panic in this streaming
/// task, so this path must be panic-free. The caller flushes the remaining `buf`
/// once the stream ends.
#[cfg(feature = "llm")]
fn split_think_delta(delta: &str, in_think: &mut bool, buf: &mut String, out: &mut Vec<ThinkPart>) {
    buf.push_str(delta);
    loop {
        if *in_think {
            if let Some(end) = buf.find("</think>") {
                if end > 0 {
                    out.push(ThinkPart::Reasoning(buf[..end].to_string()));
                }
                *buf = buf[end + "</think>".len()..].to_string();
                *in_think = false;
                continue;
            }
            let safe = flush_boundary(buf, 8);
            if safe > 0 {
                out.push(ThinkPart::Reasoning(buf[..safe].to_string()));
                *buf = buf[safe..].to_string();
            }
            break;
        } else if let Some(start) = buf.find("<think>") {
            if start > 0 {
                out.push(ThinkPart::Content(buf[..start].to_string()));
            }
            *buf = buf[start + "<think>".len()..].to_string();
            *in_think = true;
            continue;
        } else {
            let safe = flush_boundary(buf, 7);
            if safe > 0 {
                out.push(ThinkPart::Content(buf[..safe].to_string()));
                *buf = buf[safe..].to_string();
            }
            break;
        }
    }
}

pub(crate) async fn chat_last_session_impl(State(state): State<AppState>) -> Json<ChatSessionResponse> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let out = tokio::task::spawn_blocking(move || {
        let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) else {
            return ChatSessionResponse {
                session_id: 0,
                messages: vec![],
            };
        };
        let session_id = store.get_or_create_last_session();
        let messages = store.load_session(session_id);
        ChatSessionResponse { session_id, messages }
    })
    .await
    .unwrap_or(ChatSessionResponse {
        session_id: 0,
        messages: vec![],
    });
    Json(out)
}

pub(crate) async fn chat_load_session_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatIdRequest>,
) -> Json<ChatSessionResponse> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let out = tokio::task::spawn_blocking(move || {
        let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) else {
            return ChatSessionResponse {
                session_id: req.id,
                messages: vec![],
            };
        };
        let messages = store.load_session(req.id);
        ChatSessionResponse {
            session_id: req.id,
            messages,
        }
    })
    .await
    .unwrap_or(ChatSessionResponse {
        session_id: req.id,
        messages: vec![],
    });
    Json(out)
}

pub(crate) async fn chat_list_sessions_impl(
    State(state): State<AppState>,
) -> Json<Vec<skill_llm::chat_store::SessionSummary>> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let out = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.list_sessions())
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Json(out)
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct QuestionsRequest {
    #[serde(default)]
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

/// `POST /llm/chat/questions`: questions asked before, for the Ask box to
/// offer again — each once, newest first, matching `q` (prefix first).
pub(crate) async fn chat_questions_impl(
    State(state): State<AppState>,
    Json(req): Json<QuestionsRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let limit = req.limit.unwrap_or(8);
    let questions = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.recent_questions(&req.q, limit))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({ "questions": questions }))
}

pub(crate) async fn chat_rename_session_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatRenameRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) {
            store.rename_session(req.id, &req.title);
        }
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn chat_delete_session_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatIdRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) {
            store.delete_session(req.id);
        }
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn chat_archive_session_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatIdRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) {
            store.archive_session(req.id);
        }
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn chat_unarchive_session_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatIdRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) {
            store.unarchive_session(req.id);
        }
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn chat_list_archived_sessions_impl(
    State(state): State<AppState>,
) -> Json<Vec<skill_llm::chat_store::SessionSummary>> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let out = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.list_archived_sessions())
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Json(out)
}

pub(crate) async fn chat_save_message_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatSaveMessageRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let id = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.save_message(req.session_id, &req.role, &req.content, req.thinking.as_deref()))
            .unwrap_or(0)
    })
    .await
    .unwrap_or(0);
    Json(serde_json::json!({"id": id}))
}

pub(crate) async fn chat_get_session_params_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatIdRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let value = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|store| store.get_session_params(req.id))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({"value": value}))
}

pub(crate) async fn chat_set_session_params_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatSessionParamsRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) {
            store.set_session_params(req.id, &req.params_json);
        }
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

pub(crate) async fn chat_new_session_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let id = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.new_session())
            .unwrap_or(0)
    })
    .await
    .unwrap_or(0);
    Json(serde_json::json!({"id": id}))
}

pub(crate) async fn chat_save_tool_calls_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatSaveToolCallsRequest>,
) -> Json<serde_json::Value> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut store) = skill_llm::chat_store::ChatStore::open(&skill_dir) {
            store.save_tool_calls(req.message_id, &req.tool_calls);
        }
    })
    .await;
    Json(serde_json::json!({"ok": true}))
}

/// Device problems to surface in this chat reply: model context for the
/// prompt, and the notice appended to the answer.
///
/// The answer is never withheld: problems are explained alongside it. The
/// notice gives full advice the first time a set of problems is seen and a
/// one-line reminder while it stays the same (a large cap with a dead
/// electrode shouldn't repeat the same paragraph every turn).
pub(crate) struct ChatDeviceNotice {
    pub(crate) prompt_context: String,
    pub(crate) notice: String,
}

pub(crate) fn chat_device_notice(state: &AppState) -> Option<ChatDeviceNotice> {
    let health = state.device_health.lock().ok()?.clone();
    if !health.connected || health.is_ok() {
        return None;
    }
    let fingerprint = health.fingerprint();
    let detailed = match state.device_health_notified.lock() {
        Ok(mut last) => {
            let fresh = *last != fingerprint;
            *last = fingerprint;
            fresh
        }
        Err(_) => true,
    };
    Some(ChatDeviceNotice {
        prompt_context: health.prompt_context()?,
        // (in the app's language; the model's context stays English)
        notice: crate::monitor::chat_notice(&health, detailed)?,
    })
}

/// Put the device context in front of the conversation as a system message
/// (merged into an existing leading one).
pub(crate) fn with_device_context(mut messages: Vec<serde_json::Value>, context: &str) -> Vec<serde_json::Value> {
    let leading_system = messages.first().and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("system");
    if leading_system {
        if let Some(content) = messages[0].get("content").and_then(|c| c.as_str()) {
            let merged = format!("{content}\n\n{context}");
            messages[0]["content"] = serde_json::Value::String(merged);
            return messages;
        }
    }
    messages.insert(0, serde_json::json!({"role": "system", "content": context}));
    messages
}

/// OpenAI's shape for the calls a turn asked for.
#[cfg(feature = "llm")]
fn openai_tool_calls(calls: &[skill_llm::tools::ToolCall]) -> Vec<serde_json::Value> {
    calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            serde_json::json!({
                "index": i,
                "id": c.id,
                "type": "function",
                "function": { "name": c.function.name, "arguments": c.function.arguments },
            })
        })
        .collect()
}

/// A request that brought its own tools: one generation, its text (streamed
/// or whole) and the tool calls it asked for, for the caller to run.
#[cfg(feature = "llm")]
async fn client_tools_response(
    srv: std::sync::Arc<skill_llm::LlmServerState>,
    messages: Vec<serde_json::Value>,
    params: skill_llm::GenParams,
    tools: Vec<skill_llm::tools::Tool>,
    want_stream: bool,
    chat_id: String,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !want_stream {
        return match skill_llm::run_chat_with_client_tools(&srv, messages, params, tools, |_d| {}).await {
            Ok(turn) => {
                let mut message = serde_json::json!({ "role": "assistant", "content": turn.content });
                if !turn.tool_calls.is_empty() {
                    message["tool_calls"] = serde_json::Value::Array(openai_tool_calls(&turn.tool_calls));
                }
                Json(serde_json::json!({
                    "id": chat_id,
                    "object": "chat.completion",
                    "choices": [{ "index": 0, "message": message, "finish_reason": turn.finish_reason }],
                    "usage": {
                        "prompt_tokens": turn.prompt_tokens,
                        "completion_tokens": turn.completion_tokens,
                        "total_tokens": turn.prompt_tokens + turn.completion_tokens,
                    },
                }))
                .into_response()
            }
            Err(e) => Json(serde_json::json!({ "error": e.to_string() })).into_response(),
        };
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
            serde_json::json!({
                "id": &chat_id,
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
            })
        };
        // As the other paths say it: the model is reading the prompt.
        let _ = tx.send(format!(
            "data: {}\n\n",
            chunk(serde_json::json!({ "phase": "prefill" }), serde_json::Value::Null)
        ));
        let mut in_think = false;
        let mut buf = String::new();
        let tx2 = tx.clone();
        let id2 = chat_id.clone();
        let result = skill_llm::run_chat_with_client_tools(&srv, messages, params, tools, |delta| {
            let mut parts: Vec<ThinkPart> = Vec::new();
            split_think_delta(delta, &mut in_think, &mut buf, &mut parts);
            for part in parts {
                let (field, text) = match part {
                    ThinkPart::Reasoning(t) => ("reasoning_content", t),
                    ThinkPart::Content(t) => ("content", t),
                };
                let c = serde_json::json!({
                    "id": &id2,
                    "object": "chat.completion.chunk",
                    "choices": [{ "index": 0, "delta": { field: text }, "finish_reason": serde_json::Value::Null }],
                });
                let _ = tx2.send(format!("data: {c}\n\n"));
            }
        })
        .await;
        if !buf.is_empty() {
            let field = if in_think { "reasoning_content" } else { "content" };
            let _ = tx.send(format!(
                "data: {}\n\n",
                chunk(serde_json::json!({ field: buf }), serde_json::Value::Null)
            ));
        }
        match result {
            Ok(turn) => {
                if !turn.tool_calls.is_empty() {
                    let calls = openai_tool_calls(&turn.tool_calls);
                    let _ = tx.send(format!(
                        "data: {}\n\n",
                        chunk(serde_json::json!({ "tool_calls": calls }), serde_json::Value::Null)
                    ));
                }
                let mut fin = chunk(serde_json::json!({}), serde_json::Value::String(turn.finish_reason));
                fin["usage"] = serde_json::json!({
                    "prompt_tokens": turn.prompt_tokens,
                    "completion_tokens": turn.completion_tokens,
                    "total_tokens": turn.prompt_tokens + turn.completion_tokens,
                });
                let _ = tx.send(format!("data: {fin}\n\n"));
            }
            Err(e) => {
                let _ = tx.send(format!(
                    "data: {}\n\n",
                    serde_json::json!({ "error": { "message": e.to_string() } })
                ));
            }
        }
        let _ = tx.send("data: [DONE]\n\n".to_string());
    });
    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
    let body = axum::body::Body::from_stream(stream.map(|s| Ok::<_, std::convert::Infallible>(s)));
    axum::response::Response::builder()
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .body(body)
        .unwrap_or_else(|_| Json(serde_json::json!({ "error": "stream setup failed" })).into_response())
}

/// A stream that first reports getting the model ready (`delta.phase`
/// `download` / `loading`, with progress), then carries the answer.
#[cfg(feature = "llm")]
fn stream_after_prep(
    state: State<AppState>,
    req: ChatCompletionsRequest,
    other: Option<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<axum::body::Bytes, std::io::Error>>();
    tokio::spawn(async move {
        let progress_tx = tx.clone();
        let on = move |p: super::settings_llm_runtime::LlmPrep| {
            let chunk = serde_json::json!({
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": p, "finish_reason": serde_json::Value::Null }],
            });
            let _ = progress_tx.send(Ok(format!("data: {chunk}\n\n").into()));
        };
        let prep = match &other {
            None => super::settings_llm_runtime::ensure_llm_ready(&state, on)
                .await
                .map(|_| ()),
            Some(model) => super::llm_engines::ensure(&state, model, None, on).await.map(|_| ()),
        };
        if let Err(why) = prep {
            let err = serde_json::json!({ "error": { "message": why } });
            let _ = tx.send(Ok(format!("data: {err}\n\ndata: [DONE]\n\n").into()));
            return;
        }
        // Ready: the usual answer, its stream passed on as it comes.
        let answer = Box::pin(llm_chat_completions_impl(state, Json(req))).await;
        let mut body = answer.into_body().into_data_stream();
        while let Some(piece) = body.next().await {
            if tx.send(piece.map_err(std::io::Error::other)).is_err() {
                break;
            }
        }
    });
    let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
    axum::response::Response::builder()
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .body(axum::body::Body::from_stream(stream))
        .unwrap_or_else(|_| Json(serde_json::json!({ "error": "stream setup failed" })).into_response())
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct RoleQuery {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

/// `GET /llm/role?role=code` (or `?model=…`): the model that use chats
/// with and how it stands — `{ role, model, status, start_error, separate,
/// n_ctx }` (`separate`: an engine beside the app's, not the app's own;
/// `n_ctx`: its context in tokens once loaded, for a client to fit its
/// history in). An editor shows this, not the app's model.
pub(crate) async fn llm_role_impl(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<RoleQuery>,
) -> Json<serde_json::Value> {
    let role = q.role.clone().unwrap_or_else(|| "chat".into());
    #[cfg(feature = "llm")]
    {
        if let Some(model) = other_model(&state, q.role.as_deref(), q.model.as_deref()) {
            let (status, error) = super::llm_engines::status(&model);
            // (0 until the model has run once: not known yet)
            let n_ctx = super::llm_engines::ready(&model)
                .map(|srv| srv.n_ctx.load(std::sync::atomic::Ordering::Relaxed))
                .filter(|n| *n > 0);
            return Json(serde_json::json!({
                "role": role, "model": model.trim_end_matches(".gguf"), "status": status,
                "start_error": error, "separate": true, "n_ctx": n_ctx,
            }));
        }
    }
    let model = state.llm_model_name.lock().map(|m| m.clone()).unwrap_or_default();
    let status = state.llm_status.lock().map(|s| s.clone()).unwrap_or_default();
    let model = if model.is_empty() {
        state
            .llm_catalog
            .lock()
            .map(|c| c.active_model.trim_end_matches(".gguf").to_string())
            .unwrap_or_default()
    } else {
        model
    };
    #[cfg(feature = "llm")]
    let n_ctx = state
        .llm_state_cell
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .map(|srv| srv.n_ctx.load(std::sync::atomic::Ordering::Relaxed))
        .filter(|n| *n > 0);
    #[cfg(not(feature = "llm"))]
    let n_ctx: Option<usize> = None;
    Json(serde_json::json!({
        "role": role, "model": model, "status": status, "start_error": null, "separate": false, "n_ctx": n_ctx,
    }))
}

/// `POST /llm/role/stop?role=code`: unload that use's model if it runs beside
/// the app's (the app's own stops with `/llm/server/stop`).
pub(crate) async fn llm_role_stop_impl(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<RoleQuery>,
) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    if let Some(model) = other_model(&state, q.role.as_deref(), q.model.as_deref()) {
        return Json(serde_json::json!({ "ok": true, "stopped": super::llm_engines::stop(&model) }));
    }
    let _ = (state, q);
    Json(serde_json::json!({ "ok": true, "stopped": false, "note": "the app's own model: /llm/server/stop" }))
}

/// The model a chat asks for when it is not the app's own (`None`: the
/// app's): `model` naming a catalog file (by its name, with or without
/// `.gguf`), else for `role: "code"` the code model (unless that is empty,
/// meaning the same as Ask's).
#[cfg(feature = "llm")]
pub(crate) fn other_model(state: &AppState, role: Option<&str>, model: Option<&str>) -> Option<String> {
    let cat = state.llm_catalog.lock().ok()?;
    let named = model.map(str::trim).filter(|m| !m.is_empty()).and_then(|m| {
        cat.entries
            .iter()
            .filter(|e| !e.is_mmproj)
            .find(|e| e.filename == m || e.filename.trim_end_matches(".gguf").eq_ignore_ascii_case(m))
            .map(|e| e.filename.clone())
    });
    let wanted = named.or_else(|| {
        (role == Some("code"))
            .then(|| state.llm_config.lock().ok().map(|c| c.code_model.clone()))
            .flatten()
            .filter(|m| !m.is_empty())
    })?;
    (wanted != cat.active_model).then_some(wanted)
}

pub(crate) async fn llm_chat_completions_impl(
    State(state): State<AppState>,
    Json(req): Json<ChatCompletionsRequest>,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let want_stream = req.stream.unwrap_or(false);
    // Paired with the actor's `chat request` / `chat done`: a gap between this
    // and `chat request` is time spent before the model (a 3.5 min one hid
    // there, in skill ranking, with nothing logged).
    tracing::info!(
        stream = want_stream,
        messages = req.messages.len(),
        "chat completion received"
    );

    #[cfg(feature = "llm")]
    {
        // Which model: the app's own, or another (an editor's code model, or
        // one named), loaded beside it.
        let other = other_model(&state, req.role.as_deref(), req.model.as_deref());
        let srv_opt = match &other {
            None => state.llm_state_cell.lock().ok().and_then(|g| g.clone()),
            Some(model) => super::llm_engines::ready(model),
        };
        let Some(srv) = srv_opt else {
            // Not running: get it ready (download, load), then answer — a
            // client only asks. A stream hears each step first.
            if want_stream {
                return stream_after_prep(State(state), req, other);
            }
            let ready = match &other {
                None => super::settings_llm_runtime::ensure_llm_ready(&state, |_| {})
                    .await
                    .map(|_| ()),
                Some(model) => super::llm_engines::ensure(&state, model, None, |_| {})
                    .await
                    .map(|_| ()),
            };
            return match ready {
                Ok(()) => Box::pin(llm_chat_completions_impl(State(state), Json(req))).await,
                Err(why) => Json(serde_json::json!({ "error": why })).into_response(),
            };
        };

        // Build params: prefer explicit `params` object, fall back to OpenAI top-level fields.
        let params_val = if req.params.is_null() || req.params.as_object().map(|o| o.is_empty()).unwrap_or(true) {
            let mut p = serde_json::Map::new();
            if let Some(t) = req.temperature {
                p.insert("temperature".into(), t.into());
            }
            if let Some(m) = req.max_tokens {
                // The field on `GenParams` is `max_tokens`. Inserting
                // `n_predict` (llama.cpp's spelling) wrote a key nothing
                // deserializes, and since `GenParams` is `#[serde(default)]`
                // with no `deny_unknown_fields` it was dropped in silence — so
                // an OpenAI-shaped request's `max_tokens` had no effect at all
                // and every such call ran to the 2048 default.
                p.insert("max_tokens".into(), m.into());
            }
            if let Some(s) = req.stop {
                p.insert("stop".into(), s);
            }
            serde_json::Value::Object(p)
        } else {
            req.params
        };
        let mut params: skill_llm::GenParams = serde_json::from_value(params_val).unwrap_or_default();
        if matches!(req.reasoning_effort.as_deref(), Some("none" | "minimal")) {
            params.thinking_budget = Some(0);
        }

        let chat_id = format!(
            "chatcmpl-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );

        // `tool_choice: "none"`: the caller's messages as they are, nothing added.
        if req.tool_choice.as_ref().and_then(|v| v.as_str()) == Some("none") {
            return client_tools_response(srv, req.messages, params, Vec::new(), want_stream, chat_id).await;
        }

        // Device problems ride along with the answer. Skipped for the UI's
        // `max_tokens: 0` warm pass, which produces no reply to attach to.
        let device_notice = if params.max_tokens == 0 {
            None
        } else {
            chat_device_notice(&state)
        };
        let messages = match &device_notice {
            Some(n) => with_device_context(req.messages, &n.prompt_context),
            None => req.messages,
        };
        let notice_text = device_notice.map(|n| format!("\n\n---\n{}", n.notice));

        // The caller's own tools: one turn, its calls handed back unrun.
        let client_tools: Vec<skill_llm::tools::Tool> = req
            .tools
            .unwrap_or_default()
            .into_iter()
            .filter_map(|t| serde_json::from_value(t).ok())
            .collect();
        if !client_tools.is_empty() {
            return client_tools_response(srv, messages, params, client_tools, want_stream, chat_id).await;
        }
        if want_stream {
            // SSE streaming response. Unbounded: the delta callbacks are sync and
            // can't wait, and the old 64-slot `try_send` dropped tokens from the
            // middle of the answer whenever the client fell 64 chunks behind.
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let chat_id2 = chat_id.clone();

            tokio::spawn(async move {
                // Track <think>...</think> tags to route to reasoning_content vs content
                let mut in_think = false;
                let mut buf = String::new();

                let result = skill_llm::run_chat_with_builtin_tools(
                    &srv, messages, params, Vec::new(),
                    |delta| {
                        // Split the delta into reasoning/content, holding back a
                        // partial tag or multi-byte char (panic-free — see
                        // `split_think_delta`). Then emit each piece as an SSE chunk.
                        let mut parts: Vec<ThinkPart> = Vec::new();
                        split_think_delta(delta, &mut in_think, &mut buf, &mut parts);
                        for part in parts {
                            let (field, text) = match part {
                                ThinkPart::Reasoning(t) => ("reasoning_content", t),
                                ThinkPart::Content(t) => ("content", t),
                            };
                            let mut delta_obj = serde_json::Map::new();
                            delta_obj.insert(field.to_string(), serde_json::Value::String(text));
                            let chunk = serde_json::json!({
                                "id": &chat_id2,
                                "object": "chat.completion.chunk",
                                "choices": [{"index": 0, "delta": delta_obj, "finish_reason": serde_json::Value::Null}],
                            });
                            let _ = tx.send(format!("data: {}\n\n", chunk));
                        }
                    },
                    |evt| {
                        // Forward generation-phase markers as an SSE chunk with a
                        // `phase` delta field so the client can show accurate
                        // progress during the pre-token lead-in.
                        // Backward-compatible: content-only consumers ignore the
                        // extra field.
                        //
                        // Tool execution belongs on this channel too. Only
                        // `Phase` used to be forwarded, so a tool round-trip sent
                        // the client NOTHING: measured on the default model with
                        // tools on, 21.1s of a 21.6s request with not one byte
                        // delivered, which is indistinguishable from a hung
                        // request. `ExecutionEnd` hands it back to "prefill"
                        // because that is what happens next — the tool result is
                        // prefilled and the model generates again.
                        let phase = match &evt {
                            skill_llm::ToolEvent::Phase { phase } => Some(phase.to_string()),
                            skill_llm::ToolEvent::ExecutionStart { .. } => Some("tool".to_string()),
                            skill_llm::ToolEvent::ExecutionEnd { .. } => Some("prefill".to_string()),
                            _ => None,
                        };
                        if let Some(phase) = phase {
                            let chunk = serde_json::json!({
                                "id": &chat_id2,
                                "object": "chat.completion.chunk",
                                "choices": [{"index": 0, "delta": {"phase": phase}, "finish_reason": serde_json::Value::Null}],
                            });
                            let _ = tx.send(format!("data: {}\n\n", chunk));
                        }
                    },
                ).await;

                // Flush remaining buffer
                if !buf.is_empty() {
                    let field = if in_think { "reasoning_content" } else { "content" };
                    let chunk = serde_json::json!({
                        "id": &chat_id2,
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {field: &buf}, "finish_reason": serde_json::Value::Null}],
                    });
                    let _ = tx.send(format!("data: {}\n\n", chunk));
                }

                // Device notice, as one more content delta.
                if let Some(text) = &notice_text {
                    let chunk = serde_json::json!({
                        "id": &chat_id2,
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": serde_json::Value::Null}],
                    });
                    let _ = tx.send(format!("data: {}\n\n", chunk));
                }

                // Send final chunk with finish_reason and usage
                match result {
                    Ok((_text, finish_reason, prompt_tokens, completion_tokens, _n_ctx)) => {
                        let final_chunk = serde_json::json!({
                            "id": &chat_id2,
                            "object": "chat.completion.chunk",
                            "choices": [{
                                "index": 0,
                                "delta": {},
                                "finish_reason": finish_reason,
                            }],
                            "usage": {
                                "prompt_tokens": prompt_tokens,
                                "completion_tokens": completion_tokens,
                                "total_tokens": prompt_tokens + completion_tokens,
                            },
                        });
                        let _ = tx.send(format!("data: {}\n\n", final_chunk));
                    }
                    Err(e) => {
                        let err_chunk = serde_json::json!({
                            "error": { "message": e.to_string() },
                        });
                        let _ = tx.send(format!("data: {}\n\n", err_chunk));
                    }
                }
                let _ = tx.send("data: [DONE]\n\n".to_string());
            });

            let stream = tokio_stream::wrappers::UnboundedReceiverStream::new(rx);
            let body = axum::body::Body::from_stream(stream.map(|s| Ok::<_, std::convert::Infallible>(s)));
            return axum::response::Response::builder()
                .header("Content-Type", "text/event-stream")
                .header("Cache-Control", "no-cache")
                .header("Connection", "keep-alive")
                .body(body)
                .unwrap_or_else(|_| Json(serde_json::json!({"error":"stream setup failed"})).into_response());
        }

        // Non-streaming response
        let result =
            skill_llm::run_chat_with_builtin_tools(&srv, messages, params, Vec::new(), |_delta| {}, |_evt| {}).await;

        return match result {
            Ok((text, finish_reason, prompt_tokens, completion_tokens, _n_ctx)) => Json(serde_json::json!({
                "id": chat_id,
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": text + notice_text.as_deref().unwrap_or("") },
                    "finish_reason": finish_reason,
                }],
                "usage": {
                    "prompt_tokens": prompt_tokens,
                    "completion_tokens": completion_tokens,
                    "total_tokens": prompt_tokens + completion_tokens,
                }
            }))
            .into_response(),
            Err(e) => Json(serde_json::json!({"error": e.to_string()})).into_response(),
        };
    }

    #[cfg(not(feature = "llm"))]
    {
        let _ = req;
        let _ = state;
        let _ = want_stream;
        Json(serde_json::json!({
            "content": "Daemon LLM unavailable (compiled without llm feature)",
            "finish_reason": "stop",
            "prompt_tokens": 0,
            "completion_tokens": 0,
            "n_ctx": 0
        }))
        .into_response()
    }
}

pub(crate) async fn llm_embed_image_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmImageRequest>,
) -> Json<serde_json::Value> {
    let bytes = match base64::engine::general_purpose::STANDARD.decode(req.png_base64.as_bytes()) {
        Ok(b) => b,
        Err(e) => return Json(serde_json::json!({"error": format!("invalid base64: {e}")})),
    };

    #[cfg(feature = "llm")]
    {
        let srv_opt = state.llm_state_cell.lock().ok().and_then(|g| g.clone());
        let Some(srv) = srv_opt else {
            return Json(serde_json::json!({"error":"LLM server not running"}));
        };
        if !srv.vision_ready.load(std::sync::atomic::Ordering::Relaxed) {
            return Json(serde_json::json!({"error":"vision not ready"}));
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        if srv
            .req_tx
            .send(skill_llm::InferRequest::EmbedImage { bytes, result_tx: tx })
            .is_err()
        {
            return Json(serde_json::json!({"error":"failed to queue embed request"}));
        }
        return match rx.await {
            Ok(Some(v)) => Json(serde_json::json!({"embedding": v})),
            Ok(None) => Json(serde_json::json!({"embedding": serde_json::Value::Null})),
            Err(e) => Json(serde_json::json!({"error": e.to_string()})),
        };
    }

    #[cfg(not(feature = "llm"))]
    {
        let _ = bytes;
        let _ = state;
        Json(serde_json::json!({"error":"LLM unavailable"}))
    }
}

pub(crate) async fn llm_ocr_impl(
    State(state): State<AppState>,
    Json(req): Json<LlmImageRequest>,
) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    {
        let srv_opt = state.llm_state_cell.lock().ok().and_then(|g| g.clone());
        let Some(srv) = srv_opt else {
            return Json(serde_json::json!({"error":"LLM server not running"}));
        };

        let data_url = format!("data:image/png;base64,{}", req.png_base64);
        let messages = vec![
            serde_json::json!({
                "role": "system",
                "content": "You are an OCR assistant. Extract ALL visible text from the image exactly as it appears. Output only the extracted text, nothing else. Preserve line breaks. If no text is visible, output an empty string."
            }),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type":"image_url","image_url":{"url": data_url}},
                    {"type":"text","text":"Extract all visible text from this screenshot."}
                ]
            }),
        ];

        let params = skill_llm::GenParams {
            max_tokens: 2048,
            temperature: 0.0,
            thinking_budget: Some(0),
            ..Default::default()
        };

        let result =
            skill_llm::run_chat_with_builtin_tools(&srv, messages, params, Vec::new(), |_delta| {}, |_evt| {}).await;

        return match result {
            Ok((text, ..)) => Json(serde_json::json!({"text": text.trim()})),
            Err(e) => Json(serde_json::json!({"error": e.to_string()})),
        };
    }

    #[cfg(not(feature = "llm"))]
    {
        let _ = req;
        let _ = state;
        Json(serde_json::json!({"error":"LLM unavailable"}))
    }
}

#[cfg_attr(not(feature = "llm"), allow(unused_variables))]
pub(crate) async fn llm_abort_stream_impl(State(state): State<AppState>) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    {
        if let Ok(guard) = state.llm_state_cell.lock() {
            if let Some(srv) = guard.as_ref() {
                srv.abort_tx.send_modify(|v| *v = v.wrapping_add(1));
            }
        }
    }
    Json(serde_json::json!({"ok": true}))
}

#[cfg_attr(not(feature = "llm"), allow(unused_variables))]
pub(crate) async fn llm_cancel_tool_call_impl(
    State(state): State<AppState>,
    Json(req): Json<ToolCancelRequest>,
) -> Json<serde_json::Value> {
    #[cfg(feature = "llm")]
    {
        if let Ok(guard) = state.llm_state_cell.lock() {
            if let Some(srv) = guard.as_ref() {
                if let Ok(mut c) = srv.cancelled_tool_calls.lock() {
                    c.insert(req.tool_call_id);
                }
            }
        }
    }
    #[cfg(not(feature = "llm"))]
    {
        let _ = req;
    }
    Json(serde_json::json!({"ok": true}))
}

#[cfg(test)]
mod flush_boundary_tests {
    use super::flush_boundary;

    /// Reproduces the daemon crash: the model streams multi-byte output (Fara,
    /// multilingual, emitted "三" = "three"). A raw `len - 7` slice landed inside
    /// the 3-byte char and panicked ("not a char boundary"); flush_boundary must
    /// floor to the char start so `buf[..safe]`/`buf[safe..]` never panic.
    #[test]
    fn floors_into_multibyte_char() {
        let buf = "三"; // 3 bytes, one char
        for back in 0..=4 {
            let safe = flush_boundary(buf, back);
            assert!(buf.is_char_boundary(safe), "back={back} gave mid-char offset {safe}");
            // Must not panic — exercise both halves the splitter slices.
            let _ = (&buf[..safe], &buf[safe..]);
        }
    }

    /// ASCII behaves exactly like the old `len - back` (no flooring needed).
    #[test]
    fn ascii_is_exact() {
        let buf = "hello world"; // 11 bytes
        assert_eq!(flush_boundary(buf, 7), 4);
        assert_eq!(flush_boundary(buf, 0), 11);
        assert_eq!(flush_boundary(buf, 100), 0); // saturates
    }

    /// Mixed ASCII + CJK tail: holding back 1 byte lands raw offset 6 inside the
    /// 3-byte "三"; flooring must back it down to 4 so "red " flushes and the
    /// multi-byte char is held whole (this is the exact daemon-crash shape).
    #[test]
    fn mixed_ascii_and_cjk() {
        let buf = "red 三"; // "red " = 4 bytes, "三" = 3 bytes → 7 total
        let safe = flush_boundary(buf, 1);
        assert_eq!(safe, 4, "raw offset 6 is mid-char; must floor to 4");
        assert!(buf.is_char_boundary(safe));
        assert_eq!(&buf[..safe], "red ");
        let _ = &buf[safe..]; // "三" — must not panic
    }
}

#[cfg(test)]
mod split_think_tests {
    use super::{split_think_delta, ThinkPart};

    /// Drive `split_think_delta` over a list of deltas exactly as the SSE handler
    /// does (including the end-of-stream flush of the held-back tail), returning
    /// the reconstructed (reasoning, content) strings.
    fn run(deltas: &[&str]) -> (String, String) {
        let mut in_think = false;
        let mut buf = String::new();
        let mut parts: Vec<ThinkPart> = Vec::new();
        for d in deltas {
            split_think_delta(d, &mut in_think, &mut buf, &mut parts);
        }
        // End-of-stream flush (mirrors the handler's post-loop flush of `buf`).
        if !buf.is_empty() {
            parts.push(if in_think {
                ThinkPart::Reasoning(buf.clone())
            } else {
                ThinkPart::Content(buf.clone())
            });
        }
        let mut reasoning = String::new();
        let mut content = String::new();
        for p in parts {
            match p {
                ThinkPart::Reasoning(t) => reasoning.push_str(&t),
                ThinkPart::Content(t) => content.push_str(&t),
            }
        }
        (reasoning, content)
    }

    #[test]
    fn whole_delta_with_think_and_cjk() {
        let (r, c) = run(&["<think>reasoning here</think>红、绿、蓝是三原色。"]);
        assert_eq!(r, "reasoning here");
        assert_eq!(c, "红、绿、蓝是三原色。");
    }

    /// The exact daemon-crash scenario: multilingual (CJK) content streamed so the
    /// 7-byte content hold-back repeatedly lands inside a 3-byte char. Must not
    /// panic and must reconstruct the full string.
    #[test]
    fn cjk_content_split_at_char_boundaries() {
        let text = "三原色：红绿蓝。🎨 mixed 日本語 and emoji 😀 end.";
        // Feed as many small deltas split ONLY at char boundaries, but 1 char each
        // so the tail is always a fresh multi-byte char under the 7-byte hold-back.
        let deltas: Vec<String> = text.chars().map(|ch| ch.to_string()).collect();
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let (r, c) = run(&refs);
        assert_eq!(r, "");
        assert_eq!(c, text, "CJK/emoji content must round-trip without loss or panic");
    }

    /// Empty `<think>` block (reasoning models emit `<think>\n\n</think>`) followed
    /// by CJK, fed char-by-char across the tag + char boundaries.
    #[test]
    fn empty_think_prefix_then_cjk_charwise() {
        let text = "<think>\n\n</think>答案是：蓝色🌊";
        let deltas: Vec<String> = text.chars().map(|ch| ch.to_string()).collect();
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let (r, c) = run(&refs);
        assert_eq!(r, "\n\n");
        assert_eq!(c, "答案是：蓝色🌊");
    }

    /// A `<think>` tag itself split across deltas must still be detected (not
    /// leaked into content) and CJK reasoning must round-trip.
    #[test]
    fn think_tag_split_across_deltas() {
        let (r, c) = run(&["<thi", "nk>推", "理内容", "</thin", "k>结果"]);
        assert_eq!(r, "推理内容");
        assert_eq!(c, "结果");
    }
}

#[cfg(test)]
mod device_notice_tests {
    use super::*;
    use skill_daemon_common::device_health::{DeviceHealth, HealthIssue, Severity};

    fn state_with(issues: Vec<HealthIssue>) -> (tempfile::TempDir, AppState) {
        let td = tempfile::tempdir().unwrap();
        let st = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        *st.device_health.lock().unwrap() = DeviceHealth {
            connected: true,
            device_name: Some("MuseS".into()),
            issues,
            usable_channels: vec!["TP9".into(), "AF8".into(), "TP10".into()],
            total_channels: 4,
            ..Default::default()
        };
        (td, st)
    }

    fn no_signal_af7() -> HealthIssue {
        HealthIssue {
            code: "no_signal".into(),
            severity: Severity::Warning,
            message: "No signal on AF7.".into(),
            advice: "Moisten the forehead sensor.".into(),
            channels: vec!["AF7".into()],
        }
    }

    #[test]
    fn healthy_or_disconnected_device_adds_nothing() {
        let (_td, st) = state_with(vec![]);
        assert!(chat_device_notice(&st).is_none());
        st.device_health.lock().unwrap().connected = false;
        assert!(chat_device_notice(&st).is_none());
    }

    #[test]
    fn full_advice_first_then_a_short_reminder_until_problems_change() {
        let (_td, st) = state_with(vec![no_signal_af7()]);
        let first = chat_device_notice(&st).unwrap();
        // (in the app's language: what to do with the electrode named)
        assert!(
            first.notice.contains("No signal on AF7. Adjust the headset"),
            "{}",
            first.notice
        );
        assert!(first.notice.contains("3 of 4 electrodes"), "{}", first.notice);
        assert!(first.prompt_context.contains("Answer the user's question fully"));

        let again = chat_device_notice(&st).unwrap();
        assert!(
            again.notice.contains("No signal on an electrode (AF7)"),
            "{}",
            again.notice
        );
        assert!(!again.notice.contains("Adjust"), "reminder only: {}", again.notice);

        st.device_health.lock().unwrap().issues.push(HealthIssue {
            code: "battery_low".into(),
            severity: Severity::Warning,
            message: "Battery is low (15%).".into(),
            advice: "Charge it soon.".into(),
            channels: vec![],
        });
        let changed = chat_device_notice(&st).unwrap();
        assert!(
            changed.notice.contains("15% left. Charge it soon"),
            "{}",
            changed.notice
        );
    }

    #[test]
    fn device_context_merges_into_a_leading_system_message() {
        let msgs = vec![
            serde_json::json!({"role": "system", "content": "You are helpful."}),
            serde_json::json!({"role": "user", "content": "hi"}),
        ];
        let out = with_device_context(msgs, "EEG device status: …");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["content"], "You are helpful.\n\nEEG device status: …");

        let out = with_device_context(vec![serde_json::json!({"role": "user", "content": "hi"})], "ctx");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out[1]["role"], "user");
    }
}

#[cfg(all(test, feature = "llm"))]
mod stream_tests {
    use super::*;
    use skill_llm::{GenMetrics, InferRequest, InferToken, LlmServerState};

    /// A daemon whose model is a stand-in: for each request it says
    /// `prefill`, sends `n` one-word tokens and finishes, then reports that
    /// it is done on the returned channel.
    fn with_fake_model(n: usize) -> (tempfile::TempDir, AppState, tokio::sync::mpsc::UnboundedReceiver<()>) {
        let td = tempfile::tempdir().unwrap();
        let st = AppState::new_for_tests("t".into(), td.path().to_path_buf());
        let (srv, mut requests) = LlmServerState::with_actor_channel("fake");
        *st.llm_state_cell.lock().unwrap() = Some(srv);
        let (done_tx, done_rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            while let Some(req) = requests.blocking_recv() {
                if let InferRequest::Generate { token_tx, .. } = req {
                    token_tx.send(InferToken::Status("prefill".into())).ok();
                    for i in 0..n {
                        token_tx.send(InferToken::Delta(format!("w{i} "))).ok();
                    }
                    token_tx
                        .send(InferToken::Done {
                            finish_reason: "stop".into(),
                            prompt_tokens: 3,
                            completion_tokens: n,
                            n_ctx: 4096,
                            metrics: GenMetrics::default(),
                        })
                        .ok();
                    done_tx.send(()).ok();
                }
            }
        });
        (td, st, done_rx)
    }

    /// The `data:` payloads of an SSE body, in order.
    async fn sse_payloads(resp: axum::response::Response) -> Vec<String> {
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec())
            .unwrap()
            .lines()
            .filter_map(|l| l.strip_prefix("data: ").map(str::to_string))
            .collect()
    }

    fn stream_request() -> ChatCompletionsRequest {
        serde_json::from_value(serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}],
            "stream": true,
            "params": {"max_tokens": 1000},
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_slow_reader_still_gets_every_token_and_prefill_comes_first() {
        // (more tokens than the old 64-chunk queue, which dropped the rest)
        const N: usize = 500;
        let (_td, st, mut done) = with_fake_model(N);
        let resp = llm_chat_completions_impl(State(st), Json(stream_request())).await;

        // The slow reader: nothing is read until the model has sent it all
        // and the daemon has had time to queue it.
        done.recv().await.expect("the fake model answered");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let payloads = sse_payloads(resp).await;
        let chunks: Vec<serde_json::Value> = payloads.iter().filter_map(|p| serde_json::from_str(p).ok()).collect();
        let delta = |c: &serde_json::Value| c["choices"][0]["delta"].clone();

        assert_eq!(delta(&chunks[0])["phase"], "prefill", "first chunk: {}", chunks[0]);
        let text: String = chunks
            .iter()
            .filter_map(|c| delta(c)["content"].as_str().map(str::to_string))
            .collect();
        let expected: String = (0..N).map(|i| format!("w{i} ")).collect();
        assert_eq!(text, expected, "every token, in order");
        assert_eq!(payloads.last().map(String::as_str), Some("[DONE]"));
    }
}
