// SPDX-License-Identifier: GPL-3.0-only
//! The app's only way to the daemon: its HTTP API on 127.0.0.1, with the
//! bearer token from the shared config directory. The app holds no state the
//! daemon doesn't hand it; a poller turns the daemon's answers into
//! [`Snapshot`]s for the UI.

use std::time::{Duration, Instant};

use std::sync::mpsc;

use serde::Serialize;
use serde::de::DeserializeOwned;
use skill_daemon_common::{
    LabelEmbeddingStatus, LabelEntry, LabelSearchResponse, LlmDownloadItem, PROTOCOL_VERSION, SearchLabelsRequest,
    StatusResponse, VersionResponse,
};

/// Where the daemon listens unless `SKILL_DAEMON_ADDR` says otherwise; the
/// same default the Tauri shell and the daemon use.
pub const DEFAULT_ADDR: &str = "127.0.0.1:18444";

/// How long an action (POST / PUT / DELETE) may take; polls give up after 2 s.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(60);

/// How long after start an engine that does not answer is still starting.
const STARTING: Duration = Duration::from_secs(5);

/// The actions that take longer, as the web client's LONG_TIMEOUT_MS has
/// them. They run on a thread of their own so the poll goes on meanwhile.
pub fn action_timeout(path: &str) -> Duration {
    let secs = match path {
        "/v1/settings/screenshot/rebuild-embeddings" | "/v1/labels/reembed" => 600,
        "/v1/labels/index/benchmark" | "/v1/models/text-embedding" | "/v1/skills/sync-now" => 120,
        "/v1/history/export/bids" => 3600,
        // On a thread of its own (over ACTION_TIMEOUT), not holding up the
        // rest: it waits for a pause in typing, then for the model.
        "/v1/llm/suggest-question" => 90,
        // A keystroke's: quick, or not worth waiting for.
        p if on_keystroke(p) => 5,
        // UMAP over two stretches' embeddings (the GPU's, else the CPU's).
        crate::pages::umap::PATH => 300,
        _ => return ACTION_TIMEOUT,
    };
    Duration::from_secs(secs)
}

/// Asked on each keystroke: on a thread of its own, so the answer never waits
/// behind the poll (a reply for older text is dropped by its screen).
fn on_keystroke(path: &str) -> bool {
    path == "/v1/llm/suggest-related"
}

/// A read that listens before it answers (LSL discovery: 3 s).
fn slow_read(path: &str) -> bool {
    path == "/v1/lsl/discover"
}

/// A read of whole recordings, which can take a while.
fn heavy_read(path: &str) -> bool {
    path.starts_with("/v1/analysis/") || path.starts_with("/v1/history/") || path == "/v1/search/body"
}

/// How long a GET of `path` may take: a poll only has to notice an engine
/// that is gone (2 s); a read of whole recordings is waited for as an action
/// is (an engine just started takes 3-4 s over its first list of sessions,
/// and Compare said it took too long).
fn read_timeout(path: &str) -> Duration {
    if heavy_read(path) {
        ACTION_TIMEOUT
    } else if slow_read(path) {
        Duration::from_secs(10)
    } else {
        Duration::from_secs(2)
    }
}

/// How the app stands with the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Connection {
    /// No answer yet.
    #[default]
    Connecting,
    Connected,
    /// It answered but refused the token (missing, stale, or from another
    /// config root).
    Unauthorized(String),
    /// It answered with a protocol this build doesn't speak.
    Incompatible {
        daemon: u32,
    },
    /// Nothing listening, or it didn't answer in time.
    Unreachable(String),
}

/// One poll's worth of what the daemon said.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub base_url: String,
    pub connection: Connection,
    pub version: Option<VersionResponse>,
    pub status: Option<StatusResponse>,
    /// Round trip of the `/v1/version` request.
    pub latency_ms: Option<u32>,
    /// `/v1/llm/downloads`, fetched only while a page [`Needs`] it.
    pub downloads: Option<Vec<LlmDownloadItem>>,
    /// What the page on show polls ([`Needs::reads`]), by path.
    pub reads: std::collections::BTreeMap<&'static str, serde_json::Value>,
    /// The last action that failed, for the page that asked for it.
    pub action_error: Option<String>,
    /// Answers to one-shot [`Fetch`]es and tagged [`Request::Call`]s since
    /// the last snapshot; the page keeps what it wants of them.
    pub fetched: Vec<Fetched>,
}

impl Snapshot {
    /// What polling `path` last answered (see [`Needs::reads`]).
    pub fn read(&self, path: &str) -> Option<&serde_json::Value> {
        self.reads.get(path)
    }
}

/// Something read once, when a page asks (not polled).
#[derive(Debug, Clone, PartialEq)]
pub enum Fetch {
    /// `GET /v1/labels`.
    Labels,
    /// `POST /v1/labels/search` for `query`.
    LabelSearch { query: String },
    /// `GET /v1/labels/embedding-status`.
    LabelEmbeddingStatus,
    /// `GET /v1/ui/whats-new-seen`: the last version whose notes were dismissed.
    WhatsNewSeen,
    /// Any GET answered with JSON, kept as it came (a settings struct: the
    /// page edits the fields it knows and sends the rest back unchanged).
    Json { path: String, tag: &'static str },
    /// A read the daemon serves as a POST with a body (shell-hook status,
    /// recent commands), answered as [`Fetched::Json`].
    PostJson {
        path: String,
        body: serde_json::Value,
        tag: &'static str,
    },
}

impl Fetch {
    /// Where it reads from.
    pub fn path(&self) -> &str {
        match self {
            Fetch::Labels => "/v1/labels",
            Fetch::LabelSearch { .. } => "/v1/labels/search",
            Fetch::LabelEmbeddingStatus => "/v1/labels/embedding-status",
            Fetch::WhatsNewSeen => "/v1/ui/whats-new-seen",
            Fetch::Json { path, .. } | Fetch::PostJson { path, .. } => path,
        }
    }
}

/// What went wrong, for a person: without where (`/v1/…: `), and in words
/// where it is only that it took too long. The log has it whole.
pub fn said(error: &str) -> String {
    let what = match error.split_once(": ") {
        Some((path, rest)) if path.starts_with('/') => rest,
        _ => error,
    };
    if what.contains("timeout") || what.contains("timed out") {
        return crate::i18n::t("app.error.slow");
    }
    if what.to_lowercase().contains("connection refused") {
        return crate::i18n::t("app.error.offline");
    }
    let mut c = what.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// What a [`Fetch`] (or a tagged call) brought back.
#[derive(Debug, Clone, PartialEq)]
pub enum Fetched {
    Labels(Vec<LabelEntry>),
    LabelSearch {
        query: String,
        response: LabelSearchResponse,
    },
    LabelEmbeddingStatus(LabelEmbeddingStatus),
    WhatsNewSeen(String),
    Json {
        tag: &'static str,
        value: serde_json::Value,
    },
    /// The answer to a [`Request::Call`] with a `tag`.
    Called {
        tag: &'static str,
        response: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Post,
    Put,
    Patch,
    Delete,
}

/// Daemon paths a page polls while it shows ([`Needs::reads`]).
pub mod polled {
    pub const SCREENSHOT_METRICS: &str = "/v1/settings/screenshot/metrics";
    pub const DND_STATUS: &str = "/v1/settings/dnd/status";
    pub const EXG_STATUS: &str = "/v1/models/status";
    pub const LLM_STATUS: &str = "/v1/llm/server/status";
    pub const TTS_STATUS: &str = "/v1/tts/status";
    pub const DEVICES: &str = "/v1/devices";
    pub const DEVICE_LOG: &str = "/v1/settings/device-log";
    pub const GPU_STATS: &str = "/v1/settings/gpu-stats";
    pub const ACTIVE_WINDOW: &str = "/v1/activity/current-window";
    pub const LAST_INPUT: &str = "/v1/activity/last-input";
    pub const FATIGUE: &str = "/v1/validation/fatigue-index";
    pub const IROH_INFO: &str = "/v1/iroh/info";
    pub const IROH_CLIENTS: &str = "/v1/iroh/clients";
    pub const HOOK_STATUSES: &str = "/v1/hooks/statuses";
    pub const LATEST_BANDS: &str = "/v1/activity/latest-bands";
}

/// What the page on screen wants polled beyond the connection and status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    /// `/v1/llm/downloads` (typed: [`Snapshot::downloads`]).
    pub downloads: bool,
    /// Paths read as JSON each poll (see [`polled`]), into [`Snapshot::reads`].
    pub reads: Vec<&'static str>,
}

/// What the UI asks of the daemon worker.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// The page changed: poll this from now on (and now).
    Need(Needs),
    /// Read something once.
    Fetch(Fetch),
    /// An action: `method` `path` with `body`; then the `then` fetches (what
    /// it changed), and a poll at once. With a `tag`, the answer comes back
    /// as [`Fetched::Called`].
    Call {
        method: Method,
        path: String,
        body: serde_json::Value,
        tag: Option<&'static str>,
        then: Vec<Fetch>,
    },
    /// POST `body` to an endpoint that answers in server-sent events (a
    /// chat completion): read on a thread of its own, each event handed on
    /// as it comes as a [`Streamed`] with `tag`.
    Stream {
        path: String,
        body: serde_json::Value,
        tag: &'static str,
    },
}

/// One event of a [`Request::Stream`].
#[derive(Debug, Clone, PartialEq)]
pub struct Streamed {
    pub tag: &'static str,
    pub event: StreamEvent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// One `data:` line's JSON.
    Data(serde_json::Value),
    /// The stream ended (`[DONE]`, or the connection closed).
    Done,
    /// It could not start, or broke off.
    Error(String),
}

/// The JSON of one server-sent-events line, `None` for anything else
/// (comments, blank lines, `[DONE]`).
pub fn sse_data(line: &str) -> Option<serde_json::Value> {
    let data = line.trim().strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    serde_json::from_str(data).ok()
}

impl Fetch {
    /// GET `path`, answered as [`Fetched::Json`] with `tag`.
    pub fn get(path: impl Into<String>, tag: &'static str) -> Self {
        Fetch::Json { path: path.into(), tag }
    }

    /// A read served as a POST with `body`, answered as [`Fetched::Json`].
    pub fn post(path: impl Into<String>, body: serde_json::Value, tag: &'static str) -> Self {
        Fetch::PostJson {
            path: path.into(),
            body,
            tag,
        }
    }
}

impl Request {
    /// GET `path` once, answered as [`Fetched::Json`] with `tag`.
    pub fn get(path: impl Into<String>, tag: &'static str) -> Self {
        Request::Fetch(Fetch::get(path, tag))
    }

    /// A POST with nothing to fetch after ([`tagged`](Self::tagged) and
    /// [`then`](Self::then) add to it).
    pub fn post(path: impl Into<String>, body: serde_json::Value) -> Self {
        Self::call(Method::Post, path, body)
    }

    /// A PATCH, as [`post`](Self::post).
    pub fn patch(path: impl Into<String>, body: serde_json::Value) -> Self {
        Self::call(Method::Patch, path, body)
    }

    fn call(method: Method, path: impl Into<String>, body: serde_json::Value) -> Self {
        Request::Call {
            method,
            path: path.into(),
            body,
            tag: None,
            then: vec![],
        }
    }

    /// The call's answer comes back as [`Fetched::Called`] with `tag`
    /// (a tag, or an `Option` of one).
    pub fn tagged(mut self, t: impl Into<Option<&'static str>>) -> Self {
        if let Request::Call { tag, .. } = &mut self {
            *tag = t.into();
        }
        self
    }

    /// What to read again after the call (what it changed).
    pub fn then(mut self, fetches: impl IntoIterator<Item = Fetch>) -> Self {
        if let Request::Call { then, .. } = &mut self {
            then.extend(fetches);
        }
        self
    }
}

#[derive(Clone)]
pub struct DaemonClient {
    base_url: String,
    agent: ureq::Agent,
}

impl DaemonClient {
    pub fn from_env() -> Self {
        let addr = std::env::var("SKILL_DAEMON_ADDR").unwrap_or_else(|_| DEFAULT_ADDR.to_string());
        Self::new(format!("http://{addr}"))
    }

    /// Where the daemon answers (`http://host:port`).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn new(base_url: String) -> Self {
        let agent = ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .new_agent();
        Self { base_url, agent }
    }

    /// GET `path` as JSON, authenticated.
    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, RequestError> {
        let token = load_token().map_err(RequestError::Token)?;
        let request = (self.agent.get(format!("{}{path}", self.base_url)).config())
            .timeout_global(Some(read_timeout(path)))
            .build();
        let mut response = request
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .map_err(RequestError::from)?;
        response
            .body_mut()
            .read_json::<T>()
            .map_err(|e| RequestError::Decode(e.to_string()))
    }

    /// POST `body` as JSON, authenticated; the answer is discarded.
    #[cfg(test)]
    pub fn post<B: Serialize>(&self, path: &str, body: &B) -> Result<(), RequestError> {
        self.call(Method::Post, path, body).map(drop)
    }

    /// `method` `path` with `body` as JSON (none for DELETE), authenticated;
    /// the answer as JSON (`null` when it has none).
    pub fn call<B: Serialize>(&self, method: Method, path: &str, body: &B) -> Result<serde_json::Value, RequestError> {
        let token = load_token().map_err(RequestError::Token)?;
        let url = format!("{}{path}", self.base_url);
        let auth = format!("Bearer {token}");
        // Actions may do real work before they answer (a label is embedded,
        // the first time with the model loading): far longer than a poll,
        // whose short timeout only has to notice a daemon that is gone.
        let mut response = match method {
            Method::Post => self
                .agent
                .post(url)
                .config()
                .timeout_global(Some(action_timeout(path)))
                .build()
                .header("Authorization", &auth)
                .send_json(body),
            Method::Put => self
                .agent
                .put(url)
                .config()
                .timeout_global(Some(action_timeout(path)))
                .build()
                .header("Authorization", &auth)
                .send_json(body),
            Method::Patch => self
                .agent
                .patch(url)
                .config()
                .timeout_global(Some(action_timeout(path)))
                .build()
                .header("Authorization", &auth)
                .send_json(body),
            Method::Delete => self
                .agent
                .delete(url)
                .config()
                .timeout_global(Some(action_timeout(path)))
                .build()
                .header("Authorization", &auth)
                .call(),
        }
        .map_err(RequestError::from)?;
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| RequestError::Decode(e.to_string()))?;
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| RequestError::Decode(e.to_string()))
    }

    /// POST `body` and read the server-sent events it answers with, each
    /// `data:` handed to `on_event` as it arrives. No overall timeout: a
    /// generation runs as long as it runs (abort it through the daemon).
    pub fn stream<B: Serialize>(
        &self,
        path: &str,
        body: &B,
        mut on_event: impl FnMut(serde_json::Value),
    ) -> Result<(), RequestError> {
        use std::io::BufRead;
        let token = load_token().map_err(RequestError::Token)?;
        let mut response = self
            .agent
            .post(format!("{}{path}", self.base_url))
            .config()
            .timeout_global(None)
            .timeout_connect(Some(Duration::from_secs(5)))
            .build()
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(body)
            .map_err(RequestError::from)?;
        // Not a stream (the server is not running, say): its error, if any.
        let is_stream = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        if !is_stream {
            let text = response
                .body_mut()
                .read_to_string()
                .map_err(|e| RequestError::Decode(e.to_string()))?;
            let v: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
            let error = v["error"]["message"]
                .as_str()
                .or(v["error"].as_str())
                .map(str::to_string);
            return match error {
                Some(e) => Err(RequestError::Refused(e)),
                None => {
                    on_event(v);
                    Ok(())
                }
            };
        }
        let reader = std::io::BufReader::new(response.body_mut().as_reader());
        for line in reader.lines() {
            let line = line.map_err(|e| RequestError::Decode(e.to_string()))?;
            if line.trim() == "data: [DONE]" {
                break;
            }
            if let Some(v) = sse_data(&line) {
                on_event(v);
            }
        }
        Ok(())
    }

    /// POST `body`, the answer decoded.
    fn post_for<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T, RequestError> {
        let v = self.call(Method::Post, path, body)?;
        serde_json::from_value(v).map_err(|e| RequestError::Decode(e.to_string()))
    }

    /// Reads one [`Fetch`].
    pub fn fetch(&self, f: &Fetch) -> Result<Fetched, RequestError> {
        Ok(match f {
            Fetch::Labels => Fetched::Labels(self.get("/v1/labels")?),
            Fetch::LabelSearch { query } => Fetched::LabelSearch {
                query: query.clone(),
                response: self.post_for(
                    "/v1/labels/search",
                    &SearchLabelsRequest {
                        query: query.clone(),
                        k: Some(50),
                        ..SearchLabelsRequest::default()
                    },
                )?,
            },
            Fetch::LabelEmbeddingStatus => Fetched::LabelEmbeddingStatus(self.get("/v1/labels/embedding-status")?),
            Fetch::Json { path, tag } => Fetched::Json {
                tag,
                value: self.get(path)?,
            },
            Fetch::PostJson { path, body, tag } => Fetched::Json {
                tag,
                value: self.call(Method::Post, path, body)?,
            },
            Fetch::WhatsNewSeen => {
                let v: serde_json::Value = self.get("/v1/ui/whats-new-seen")?;
                Fetched::WhatsNewSeen(v["value"].as_str().unwrap_or_default().to_string())
            }
        })
    }

    /// Asks the daemon everything the shell and the current page show, once.
    pub fn poll(&self, needs: &Needs) -> Snapshot {
        let mut snap = Snapshot {
            base_url: self.base_url.clone(),
            ..Snapshot::default()
        };
        let start = Instant::now();
        match self.get::<VersionResponse>("/v1/version") {
            Ok(version) => {
                snap.latency_ms = Some(start.elapsed().as_millis().min(u32::MAX as u128) as u32);
                snap.connection = if version.protocol_version == PROTOCOL_VERSION {
                    Connection::Connected
                } else {
                    Connection::Incompatible {
                        daemon: version.protocol_version,
                    }
                };
                snap.version = Some(version);
            }
            Err(e) => {
                snap.connection = e.into_connection();
                return snap;
            }
        }
        if snap.connection == Connection::Connected {
            match self.get::<StatusResponse>("/v1/status") {
                Ok(status) => snap.status = Some(status),
                Err(e) => log::warn!("/v1/status: {e}"),
            }
            // Each read only while a page shows it; a failure is logged and
            // leaves it out.
            for &path in &needs.reads {
                match self.get::<serde_json::Value>(path) {
                    Ok(v) => {
                        snap.reads.insert(path, v);
                    }
                    Err(e) => log::warn!("{path}: {e}"),
                }
            }
            if needs.downloads {
                match self.get::<Vec<LlmDownloadItem>>("/v1/llm/downloads") {
                    Ok(d) => snap.downloads = Some(d),
                    Err(e) => log::warn!("/v1/llm/downloads: {e}"),
                }
            }
        }
        snap
    }
}

#[derive(Debug)]
pub enum RequestError {
    Token(String),
    Status(u16),
    Transport(String),
    Decode(String),
    /// The daemon answered, with an error of its own ("LLM server not running").
    Refused(String),
}

impl RequestError {
    fn into_connection(self) -> Connection {
        match self {
            Self::Token(e) => Connection::Unauthorized(e),
            Self::Status(401 | 403) => Connection::Unauthorized("the daemon refused the token".into()),
            other => Connection::Unreachable(other.to_string()),
        }
    }
}

impl From<ureq::Error> for RequestError {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::StatusCode(code) => Self::Status(code),
            other => Self::Transport(other.to_string()),
        }
    }
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token(e) => write!(f, "auth token: {e}"),
            Self::Status(code) => write!(f, "HTTP {code}"),
            Self::Transport(e) => f.write_str(e),
            Self::Decode(e) => write!(f, "bad response: {e}"),
            Self::Refused(e) => f.write_str(e),
        }
    }
}

/// The daemon's token, read fresh each time: the daemon rewrites it on
/// restart, and a cached copy would answer 401 until the app restarted too.
pub fn load_token() -> Result<String, String> {
    let path = skill_daemon_common::paths::token_path().ok_or("no config directory on this platform")?;
    let token = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let token = token.trim();
    if token.is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    Ok(token.to_string())
}

/// Carries out one request on the worker thread.
fn run(client: &DaemonClient, request: Request, needs: &mut Needs, fetched: &mut Vec<Fetched>) -> Result<(), String> {
    match request {
        Request::Need(n) => *needs = n,
        Request::Fetch(f) => fetched.push(client.fetch(&f).map_err(|e| format!("{}: {e}", f.path()))?),
        Request::Call {
            method,
            path,
            body,
            tag,
            then,
        } => fetched.extend(call_then(client, method, &path, &body, tag, &then)?),
        // Read by the worker on a thread of its own; never here.
        Request::Stream { path, .. } => return Err(format!("{path}: a stream outside the worker")),
    }
    Ok(())
}

/// The daemon's own "no" to an action: it answers 200 with
/// `{"ok": false, "error": "…"}` ("no EEG device is streaming").
fn refusal(response: &serde_json::Value) -> Option<&str> {
    (response["ok"] == false).then(|| response["error"].as_str().unwrap_or("refused"))
}

/// An action, then what it changed read again.
fn call_then(
    client: &DaemonClient,
    method: Method,
    path: &str,
    body: &serde_json::Value,
    tag: Option<&'static str>,
    then: &[Fetch],
) -> Result<Vec<Fetched>, String> {
    let mut out = vec![];
    let response = client.call(method, path, body).map_err(|e| format!("{path}: {e}"))?;
    if let Some(tag) = tag {
        out.push(Fetched::Called { tag, response });
    } else if let Some(e) = refusal(&response) {
        // Untagged, nobody reads the answer: a refusal is the action failing.
        return Err(format!("{path}: {e}"));
    }
    for f in then {
        out.push(client.fetch(f).map_err(|e| format!("{}: {e}", f.path()))?);
    }
    Ok(out)
}

/// How often a long read or action that is out is looked for.
const ANSWER_CHECK: Duration = Duration::from_millis(25);

/// Runs the daemon conversation on a thread of its own: polls every
/// `interval`, and at once after each [`Request`], handing each [`Snapshot`]
/// to `deliver`. Ends when `deliver` returns `false` (the window has gone)
/// or every sender is dropped.
pub fn spawn_worker(
    client: DaemonClient,
    interval: Duration,
    mut deliver: impl FnMut(Snapshot) -> bool + Send + 'static,
    streamed: impl Fn(Streamed) + Send + Sync + 'static,
) -> mpsc::Sender<Request> {
    let streamed = std::sync::Arc::new(streamed);
    let (tx, rx) = mpsc::channel::<Request>();
    std::thread::Builder::new()
        .name("daemon".into())
        .spawn(move || {
            let mut needs = Needs::default();
            let mut action_error = None;
            let mut fetched = Vec::new();
            // Long actions answer here, from threads of their own.
            let (done_tx, done_rx) = mpsc::channel::<Result<Vec<Fetched>, String>>();
            // Heavy reads, one after another (the last asked for is the last
            // answered) and not in the way of the rest.
            let (read_tx, read_rx) = mpsc::channel::<Fetch>();
            let (reader, read_done) = (client.clone(), done_tx.clone());
            let heavy = std::thread::Builder::new().name("daemon-heavy".into()).spawn(move || {
                for f in read_rx {
                    let got = reader
                        .fetch(&f)
                        .map(|got| vec![got])
                        .map_err(|e| format!("{}: {e}", f.path()));
                    if read_done.send(got).is_err() {
                        return;
                    }
                }
            });
            let (started, mut answered_once) = (Instant::now(), false);
            // How many are still out, and one answered during the wait.
            let mut out = 0usize;
            let mut answered = None;
            loop {
                for done in answered.take().into_iter().chain(done_rx.try_iter()) {
                    out = out.saturating_sub(1);
                    match done {
                        Ok(got) => fetched.extend(got),
                        Err(e) => action_error = Some(e),
                    }
                }
                let mut snap = client.poll(&needs);
                // Starting, the engine inside the app is not listening yet:
                // that is connecting, not lost (no red banner for a moment).
                if matches!(snap.connection, Connection::Connected) {
                    answered_once = true;
                } else if !answered_once
                    && matches!(snap.connection, Connection::Unreachable(_))
                    && started.elapsed() < STARTING
                {
                    snap.connection = Connection::Connecting;
                }
                snap.action_error = action_error.take();
                snap.fetched = std::mem::take(&mut fetched);
                // (starting, the engine is asked again soon: the window is
                // not left saying "connecting" for a whole interval)
                let soon = snap.connection != Connection::Connected;
                if !deliver(snap) {
                    break;
                }
                // Wait for the next request (or the next poll), then take
                // every request already queued before polling again.
                // (an answer from one of the threads is shown when it comes,
                // not at the next poll)
                let until = Instant::now()
                    + if soon {
                        interval.min(Duration::from_millis(200))
                    } else {
                        interval
                    };
                let first = loop {
                    let left = until.saturating_duration_since(Instant::now());
                    let wait = if out > 0 { left.min(ANSWER_CHECK) } else { left };
                    match rx.recv_timeout(wait) {
                        Ok(r) => break Some(r),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            answered = done_rx.try_recv().ok();
                            if answered.is_some() || Instant::now() >= until {
                                break None;
                            }
                        }
                    }
                };
                for request in first.into_iter().chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                    if let Request::Stream { path, body, tag } = request {
                        let (client, out) = (client.clone(), streamed.clone());
                        let spawned = std::thread::Builder::new().name("daemon-stream".into()).spawn(move || {
                            let send = |event| out(Streamed { tag, event });
                            match client.stream(&path, &body, |v| send(StreamEvent::Data(v))) {
                                Ok(()) => send(StreamEvent::Done),
                                Err(RequestError::Refused(e)) => send(StreamEvent::Error(e)),
                                Err(e) => send(StreamEvent::Error(format!("{path}: {e}"))),
                            }
                        });
                        if let Err(e) = spawned {
                            action_error = Some(format!("start a stream: {e}"));
                        }
                        continue;
                    }
                    if let Request::Call { path, .. } = &request
                        && (action_timeout(path) > ACTION_TIMEOUT || on_keystroke(path))
                    {
                        let (client, done) = (client.clone(), done_tx.clone());
                        let spawned = std::thread::Builder::new().name("daemon-long".into()).spawn(move || {
                            if let Request::Call {
                                method,
                                path,
                                body,
                                tag,
                                then,
                            } = request
                            {
                                let _ = done.send(call_then(&client, method, &path, &body, tag, &then));
                            }
                        });
                        if let Err(e) = spawned {
                            action_error = Some(format!("start a long action: {e}"));
                        } else {
                            out += 1;
                        }
                        continue;
                    }
                    if let Request::Fetch(f) = &request
                        && heavy_read(f.path())
                        && heavy.is_ok()
                        && read_tx.send(f.clone()).is_ok()
                    {
                        out += 1;
                        continue;
                    }
                    // A read that listens before it answers: the others
                    // don't wait for it.
                    if let Request::Fetch(f) = &request
                        && matches!(f, Fetch::Json { path, .. } if slow_read(path))
                    {
                        let (client, done, f) = (client.clone(), done_tx.clone(), f.clone());
                        let spawned = std::thread::Builder::new().name("daemon-read".into()).spawn(move || {
                            let _ = done.send(
                                client
                                    .fetch(&f)
                                    .map(|got| vec![got])
                                    .map_err(|e| format!("{}: {e}", f.path())),
                            );
                        });
                        if let Err(e) = spawned {
                            action_error = Some(format!("start a long read: {e}"));
                        } else {
                            out += 1;
                        }
                        continue;
                    }
                    if let Err(e) = run(&client, request, &mut needs, &mut fetched) {
                        log::warn!("{e}");
                        action_error = Some(e);
                    }
                }
            }
        })
        .expect("spawn the daemon worker");
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads of whole recordings are waited for (a just-started engine's
    /// first list of sessions); polls give up quickly.
    #[test]
    fn reads_of_recordings_are_waited_for() {
        assert_eq!(read_timeout("/v1/history/sessions"), ACTION_TIMEOUT);
        assert_eq!(read_timeout("/v1/analysis/metrics"), ACTION_TIMEOUT);
        assert_eq!(read_timeout("/v1/lsl/discover"), Duration::from_secs(10));
        assert_eq!(read_timeout("/v1/status"), Duration::from_secs(2));
    }

    /// A 200 with `ok: false` is the action refused, with the daemon's words.
    #[test]
    fn errors_are_said_without_where() {
        crate::i18n::set_language("en");
        assert_eq!(
            said("/v1/ssvep/start: no EEG device is streaming"),
            "No EEG device is streaming"
        );
        assert_eq!(
            said("/v1/permissions: timeout: global"),
            crate::i18n::t("app.error.slow")
        );
        assert_eq!(said("refused"), "Refused");
        assert_eq!(
            said("io: Connection refused (os error 61)"),
            crate::i18n::t("app.error.offline")
        );
    }

    #[test]
    fn an_ok_false_answer_is_a_refusal() {
        let no = serde_json::json!({ "ok": false, "error": "no EEG device is streaming" });
        assert_eq!(refusal(&no), Some("no EEG device is streaming"));
        assert_eq!(refusal(&serde_json::json!({ "ok": false })), Some("refused"));
        assert_eq!(refusal(&serde_json::json!({ "ok": true })), None);
        assert_eq!(refusal(&serde_json::json!({ "run": {} })), None);
        assert_eq!(refusal(&serde_json::Value::Null), None);
    }

    #[test]
    fn sse_lines_are_read_as_the_daemon_writes_them() {
        assert_eq!(sse_data(r#"data: {"a":1}"#), Some(serde_json::json!({ "a": 1 })));
        assert_eq!(sse_data("data: [DONE]"), None);
        assert_eq!(sse_data(": keep-alive"), None);
        assert_eq!(sse_data(""), None);
    }

    /// A real reply streams in pieces: several content deltas, then the
    /// finish with token counts.
    #[test]
    #[ignore = "needs a daemon with the LLM server running"]
    fn live_chat_streams_a_reply() {
        let client = DaemonClient::from_env();
        let (mut pieces, mut text, mut usage) = (0, String::new(), None);
        let started = std::time::Instant::now();
        let mut first = None;
        client
            .stream(
                "/v1/llm/chat-completions",
                &serde_json::json!({
                    "messages": [{ "role": "user", "content": "Count from one to five in words." }],
                    "stream": true,
                    "params": { "max_tokens": 64 },
                }),
                |v| {
                    if let Some(c) = v["choices"][0]["delta"]["content"].as_str() {
                        first.get_or_insert(started.elapsed());
                        pieces += 1;
                        text.push_str(c);
                    }
                    if v["usage"].is_object() {
                        usage = Some(v["usage"].clone());
                    }
                },
            )
            .expect("stream");
        eprintln!(
            "{pieces} pieces, first after {first:?}, total {:?}: {text:?} {usage:?}",
            started.elapsed()
        );
        assert!(pieces > 3, "streamed in pieces, not one blob: {pieces}");
        assert!(usage.is_some_and(|u| u["completion_tokens"].as_u64() > Some(0)));
    }

    /// Find's labels search against the daemon: the closest by meaning
    /// first (needs labels like "deep focus while coding").
    #[test]
    #[ignore = "needs a daemon with labels"]
    fn live_text_search_finds_by_meaning() {
        use crate::pages::search;
        let client = DaemonClient::from_env();
        let mut s = search::State {
            query: "concentrating on programming".into(),
            ..search::State::default()
        };
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        // (the labels' part of the one search)
        for r in s.update(search::Msg::Search) {
            if format!("{r:?}").contains("labels/search") {
                run(&client, r, &mut needs, &mut fetched).expect("search");
            }
        }
        s.receive(&fetched, None);
        let top = &s.text.as_ref().expect("results")[0];
        assert_eq!(top["text"], "deep focus while coding", "{:?}", s.text);
    }

    /// Virtual devices against the daemon: a preset starts the source and a
    /// session records from it; Stop ends both.
    #[test]
    #[ignore = "needs a daemon"]
    fn live_virtual_device_starts_records_and_stops() {
        use crate::pages::virtual_devices as vd;
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let mut s = vd::State::default();
        s.update(vd::Msg::Select(0)); // Muse S: 4 channels
        for r in s.update(vd::Msg::Start) {
            run(&client, r, &mut needs, &mut fetched).expect("start");
        }
        s.receive(&fetched);
        assert_eq!(s.running, Some(true));
        std::thread::sleep(Duration::from_secs(6));
        let st: skill_daemon_common::StatusResponse = client.get("/v1/status").expect("status");
        assert_eq!((st.state.as_str(), st.eeg_channel_count), ("connected", 4), "{st:?}");
        assert!(st.sample_count > 0);
        fetched.clear();
        for r in s.update(vd::Msg::Stop) {
            run(&client, r, &mut needs, &mut fetched).expect("stop");
        }
        s.receive(&fetched);
        assert_eq!(s.running, Some(false));
    }

    /// A label added through the form is in the daemon, starting when the
    /// form opened.
    #[test]
    #[ignore = "needs a daemon"]
    fn live_label_entry_saves() {
        use crate::pages::label_entry;
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let mut s = label_entry::State::default();
        let opened = chrono::Utc::now().timestamp() - 30;
        for r in s.open(opened) {
            run(&client, r, &mut needs, &mut fetched).expect("recent");
        }
        s.receive(&std::mem::take(&mut fetched), None);
        s.text = "skill-app label entry test".into();
        let (sent, _) = s.update(label_entry::Msg::Save);
        for r in sent {
            run(&client, r, &mut needs, &mut fetched).expect("save");
        }
        assert!(s.receive(&fetched, None), "saved");
        let labels: Vec<serde_json::Value> = client.get("/v1/labels").expect("labels");
        let made = labels
            .iter()
            .find(|l| l["text"] == "skill-app label entry test")
            .expect("the label");
        assert_eq!(
            made["eeg_start"].as_i64(),
            Some(opened),
            "it starts when the form opened"
        );
        let id = made["id"].as_i64().unwrap();
        client
            .call(Method::Delete, &format!("/v1/labels/{id}"), &())
            .expect("tidy up");
    }

    /// Settings → Devices against the daemon: a credential set through the
    /// tab is stored, the rest of the config kept, and put back after.
    #[test]
    #[ignore = "needs a daemon"]
    fn live_device_credential_round_trip() {
        use crate::pages::settings::devices;
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let before: serde_json::Value = client.get(devices::API_PATH).expect("api config");
        let mut s = devices::State::default();
        for r in devices::on_enter() {
            run(&client, r, &mut needs, &mut fetched).expect("reads");
        }
        s.receive(&std::mem::take(&mut fetched));
        s.update(devices::Msg::EditCredential("idun_api_token"));
        s.editing.as_mut().unwrap().1 = "skill-app-test-token".into();
        for r in s.update(devices::Msg::SaveCredential) {
            run(&client, r, &mut needs, &mut fetched).expect("save");
        }
        let after: serde_json::Value = client.get(devices::API_PATH).expect("api config");
        assert_eq!(after["idun_api_token"], "skill-app-test-token");
        assert_eq!(after["brainmaster_model"], before["brainmaster_model"], "the rest kept");
        client.post(devices::API_PATH, &before).expect("restore");
    }

    /// A chat sent while the LLM server is off says so, rather than ending
    /// as an empty reply.
    #[test]
    #[ignore = "needs a daemon with the LLM server stopped"]
    fn live_chat_without_a_server_says_why() {
        let client = DaemonClient::from_env();
        let r = client.stream(
            "/v1/llm/chat-completions",
            &serde_json::json!({ "messages": [{ "role": "user", "content": "hi" }], "stream": true }),
            |_| panic!("no events"),
        );
        assert!(
            matches!(&r, Err(RequestError::Refused(e)) if e.contains("not running")),
            "{r:?}"
        );
    }

    #[test]
    fn unauthorized_statuses_say_so() {
        assert!(matches!(
            RequestError::Status(401).into_connection(),
            Connection::Unauthorized(_)
        ));
        assert!(matches!(
            RequestError::Status(500).into_connection(),
            Connection::Unreachable(_)
        ));
        assert!(matches!(
            RequestError::Token("missing".into()).into_connection(),
            Connection::Unauthorized(_)
        ));
    }

    #[test]
    fn nothing_listening_is_unreachable() {
        // Port 9 (discard) on loopback: nothing listens there in practice.
        let snap = DaemonClient::new("http://127.0.0.1:9".into()).poll(&Needs {
            downloads: true,
            reads: vec![polled::DEVICES, polled::LLM_STATUS],
        });
        assert!(
            matches!(
                snap.connection,
                Connection::Unreachable(_) | Connection::Unauthorized(_)
            ),
            "{:?}",
            snap.connection
        );
        assert!(snap.version.is_none() && snap.status.is_none() && snap.downloads.is_none());
        assert!(snap.reads.is_empty());
    }

    /// The Downloads page's actions against a real daemon, through this
    /// client: start, pause, resume, cancel, delete one small model. Run with
    /// a throwaway daemon (it downloads ~200 MB into that daemon's home):
    ///
    /// ```text
    /// HOME=/tmp/skillhome SKILL_DAEMON_ADDR=127.0.0.1:18555 skill-daemon &
    /// HOME=/tmp/skillhome SKILL_DAEMON_ADDR=127.0.0.1:18555 \
    ///   cargo test -p skill-app live_download_actions -- --ignored
    /// ```
    #[test]
    #[ignore = "needs a running daemon; downloads a model"]
    fn live_download_actions() {
        use skill_daemon_common::LlmDownloadState as S;
        // A small catalog model; name one not yet on disk to exercise a real
        // pause and resume.
        let file = std::env::var("SKILL_APP_LIVE_MODEL").unwrap_or_else(|_| "gemma-3-270m-it-Q4_0.gguf".into());
        let file = file.as_str();
        let client = DaemonClient::from_env();
        let body = serde_json::json!({ "filename": file });
        let state = || {
            let list: Vec<LlmDownloadItem> = client.get("/v1/llm/downloads").expect("downloads");
            list.into_iter().find(|i| i.filename == file).map(|i| i.state)
        };
        let wait_for = |want: &[S]| -> Option<S> {
            for _ in 0..100 {
                let s = state();
                if s.is_some_and(|s| want.contains(&s)) {
                    return s;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("never reached {want:?}; last {:?}", state());
        };

        client.post("/v1/llm/download/delete", &body).ok();
        client.post("/v1/llm/download/start", &body).expect("start");
        // Delete forgets the entry but leaves the file, so a second run finds
        // it at once: then pause and cancel must leave it alone.
        if wait_for(&[S::Downloading, S::Downloaded]) == Some(S::Downloaded) {
            client.post("/v1/llm/download/pause", &body).expect("pause");
            client.post("/v1/llm/download/cancel", &body).expect("cancel");
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(state(), Some(S::Downloaded), "pause/cancel touched a finished download");
        } else {
            client.post("/v1/llm/download/pause", &body).expect("pause");
            // A file found on disk shows `Downloading` for a moment while it
            // is checked; a pause then is overtaken by `Downloaded`.
            if wait_for(&[S::Paused, S::Downloaded]) == Some(S::Paused) {
                std::thread::sleep(Duration::from_millis(1500));
                assert_eq!(state(), Some(S::Paused), "a paused download kept going");
                client.post("/v1/llm/download/resume", &body).expect("resume");
                wait_for(&[S::Downloading, S::Downloaded]);
                client.post("/v1/llm/download/cancel", &body).expect("cancel");
                wait_for(&[S::Cancelled, S::Downloaded]);
            }
        }
        client.post("/v1/llm/download/delete", &body).expect("delete");
        for _ in 0..100 {
            if state().is_none_or(|s| s == S::NotDownloaded) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("still listed after delete: {:?}", state());
    }

    /// The Labels page's daemon traffic, through this client, against a real
    /// daemon: create, list, search by meaning, edit, delete, embedding
    /// status. Run as `live_download_actions` says.
    #[test]
    #[ignore = "needs a running daemon"]
    fn live_label_actions() {
        let client = DaemonClient::from_env();
        let created = client
            .call(
                Method::Post,
                "/v1/labels",
                &serde_json::json!({ "text": "skill-app live test: calm breathing", "context": "made by a test" }),
            )
            .expect("create");
        let id = created["id"].as_i64().expect("an id");

        let Fetched::Labels(all) = client.fetch(&Fetch::Labels).expect("list") else {
            unreachable!()
        };
        assert!(all.iter().any(|l| l.id == id));

        let Fetched::LabelSearch { response, .. } = client
            .fetch(&Fetch::LabelSearch {
                query: "slow breathing, relaxed".into(),
            })
            .expect("search")
        else {
            unreachable!()
        };
        assert!(response.error.is_none(), "{:?}", response.error);
        assert!(response.results.iter().any(|h| h.label_id == id), "{response:?}");

        client
            .call(
                Method::Put,
                &format!("/v1/labels/{id}"),
                &serde_json::json!({ "text": "skill-app live test: edited", "context": "" }),
            )
            .expect("edit");
        let Fetched::Labels(all) = client.fetch(&Fetch::Labels).expect("list") else {
            unreachable!()
        };
        assert_eq!(
            all.iter().find(|l| l.id == id).map(|l| l.text.as_str()),
            Some("skill-app live test: edited")
        );

        client
            .call(Method::Delete, &format!("/v1/labels/{id}"), &serde_json::Value::Null)
            .expect("delete");
        let Fetched::Labels(all) = client.fetch(&Fetch::Labels).expect("list") else {
            unreachable!()
        };
        assert!(!all.iter().any(|l| l.id == id));

        let Fetched::LabelEmbeddingStatus(st) = client.fetch(&Fetch::LabelEmbeddingStatus).expect("status") else {
            unreachable!()
        };
        assert!(!st.current_model.is_empty());
    }

    /// Settings → Sleep and UMAP against a real daemon: what the pages send
    /// (whole configs, bare) is what the daemon keeps. Run as
    /// `live_download_actions` says.
    #[test]
    #[ignore = "needs a running daemon"]
    fn live_settings_round_trip() {
        use crate::pages::settings::{TabData, sleep, umap};
        let client = DaemonClient::from_env();
        let (mut needs, mut fetched) = (Needs::default(), vec![]);
        let read = |path: &str| client.get::<serde_json::Value>(path).expect(path);

        let mut d = TabData {
            value: Some(read(sleep::PATH)),
            ..TabData::default()
        };
        for r in sleep::update(&mut d, &sleep::Msg::Preset(2)) {
            run(&client, r, &mut needs, &mut fetched).expect("save sleep");
        }
        let now = read(sleep::PATH);
        assert_eq!(
            (now["bedtime"].as_str(), now["preset"].as_str()),
            (Some("01:00"), Some("night_owl"))
        );
        for r in sleep::update(&mut d, &sleep::Msg::Wake(sleep::STEP_MINUTES)) {
            run(&client, r, &mut needs, &mut fetched).expect("save sleep");
        }
        assert_eq!(read(sleep::PATH)["wake_time"], "09:15");

        let mut u = TabData {
            value: Some(read(umap::PATH)),
            ..TabData::default()
        };
        umap::update(&mut u, &umap::Msg::Set("n_epochs", serde_json::json!(1500)));
        for r in umap::update(&mut u, &umap::Msg::Apply) {
            run(&client, r, &mut needs, &mut fetched).expect("save umap");
        }
        assert_eq!(read(umap::PATH)["n_epochs"], 1500);
        for r in umap::update(&mut u, &umap::Msg::Reset) {
            run(&client, r, &mut needs, &mut fetched).expect("reset umap");
        }
        assert_eq!(read(umap::PATH)["n_epochs"], 500);

        // Screenshots: a switch saves at once, and the save keeps the rest.
        use crate::pages::settings::screenshots;
        let mut sc = screenshots::State::default();
        sc.receive(
            &[client
                .fetch(&Fetch::get(screenshots::PATH, screenshots::TAG))
                .expect("screenshot config")],
            None,
        );
        let before = read(screenshots::PATH);
        for r in sc.update(screenshots::Msg::Switch("session_only")) {
            run(&client, r, &mut needs, &mut fetched).expect("save screenshots");
        }
        let after = read(screenshots::PATH);
        assert_eq!(after["session_only"], !before["session_only"].as_bool().unwrap());
        assert_eq!(after["interval_secs"], before["interval_secs"]);
        for r in sc.update(screenshots::Msg::Switch("session_only")) {
            run(&client, r, &mut needs, &mut fetched).expect("put it back");
        }
        assert_eq!(read(screenshots::PATH), before);
        fetched.clear();

        // Goals: the daily goal as the daemon reads it, and a DND field.
        use crate::pages::settings::goals;
        let mut g = goals::State::default();
        let goal_before = read(goals::GOAL_PATH);
        for r in g.update(goals::Msg::Goal(45)) {
            run(&client, r, &mut needs, &mut fetched).expect("save goal");
        }
        assert_eq!(read(goals::GOAL_PATH)["value"], 45);
        g.receive(&[client
            .fetch(&Fetch::get(goals::DND_PATH, goals::DND))
            .expect("dnd config")]);
        let dnd_before = read(goals::DND_PATH);
        for r in g.update(goals::Msg::Dnd("focus_threshold", serde_json::json!(75))) {
            run(&client, r, &mut needs, &mut fetched).expect("save dnd");
        }
        let after = read(goals::DND_PATH);
        assert_eq!(after["focus_threshold"].as_f64(), Some(75.0));
        assert_eq!(after["duration_secs"], dnd_before["duration_secs"], "the rest kept");
        client.post(goals::DND_PATH, &dnd_before).expect("restore dnd");
        client
            .post(goals::GOAL_PATH, &serde_json::json!({ "value": goal_before["value"] }))
            .expect("restore goal");
        fetched.clear();

        // EXG: overlap (saved now; `{ overlapSecs }` was not), a model family
        // chosen by the daemon, a filter field; each put back after.
        use crate::pages::settings::exg;
        let mut x = exg::State::default();
        let overlap_before = read(exg::OVERLAP_PATH);
        for r in x.update(exg::Msg::Overlap(2.5)) {
            run(&client, r, &mut needs, &mut fetched).expect("save overlap");
        }
        assert_eq!(read(exg::OVERLAP_PATH)["value"].as_f64(), Some(2.5));
        let model_before = read(exg::MODEL_PATH);
        for r in x.update(exg::Msg::SelectFamily("luna-base".into())) {
            run(&client, r, &mut needs, &mut fetched).expect("select family");
        }
        x.receive(&std::mem::take(&mut fetched), None);
        assert_eq!(x.catalog.as_ref().unwrap()["active_family"], "luna-base");
        assert_eq!(read(exg::MODEL_PATH)["model_backend"], "luna");
        let filter_before = read(exg::FILTER_PATH);
        x.receive(
            &[client
                .fetch(&Fetch::get(exg::FILTER_PATH, "exg.filter"))
                .expect("filter")],
            None,
        );
        for r in x.update(exg::Msg::Filter("low_pass_hz", serde_json::json!(30.0))) {
            run(&client, r, &mut needs, &mut fetched).expect("save filter");
        }
        let f = read(exg::FILTER_PATH);
        assert_eq!(f["low_pass_hz"].as_f64(), Some(30.0));
        assert_eq!(f["notch"], filter_before["notch"], "the rest kept");
        client.post(exg::FILTER_PATH, &filter_before).expect("restore filter");
        client.post(exg::MODEL_PATH, &model_before).expect("restore model");
        client
            .post(exg::OVERLAP_PATH, &overlap_before)
            .expect("restore overlap");
        assert_eq!(read(exg::MODEL_PATH), model_before);
        fetched.clear();

        // LLM: an inference field saved whole, then put back. (Starting the
        // server is not tried: on a real daemon that loads a model.)
        use crate::pages::settings::llm;
        let mut lm = llm::State::default();
        let llm_before = read(llm::CONFIG_PATH);
        lm.receive(&[client
            .fetch(&Fetch::get(llm::CONFIG_PATH, "llm.config"))
            .expect("llm config")]);
        for r in lm.update(llm::Msg::Config("parallel", serde_json::json!(2))) {
            run(&client, r, &mut needs, &mut fetched).expect("save llm config");
        }
        let after = read(llm::CONFIG_PATH);
        assert_eq!(after["parallel"], 2);
        assert_eq!(after["tools"], llm_before["tools"], "nested settings kept");
        client.post(llm::CONFIG_PATH, &llm_before).expect("restore llm config");
        assert_eq!(read(llm::CONFIG_PATH), llm_before);
        fetched.clear();

        // Voice: the voice and preloading, through the daemon's own engine
        // routes (nothing is spoken), then put back.
        use crate::pages::settings::tts;
        let mut v = tts::State::default();
        let voices = read("/v1/tts/voices");
        let preload_before = read(tts::PRELOAD_PATH);
        if let Some(pick) = voices["voices"]
            .as_array()
            .and_then(|a| a.last())
            .and_then(|x| x.as_str())
        {
            for r in v.update(tts::Msg::Voice(pick.into())) {
                run(&client, r, &mut needs, &mut fetched).expect("set voice");
            }
            assert_eq!(read("/v1/tts/voices")["current"], pick);
            assert_eq!(read(tts::ENGINE_PATH)["voice"], pick, "kept in settings");
            if let Some(cur) = voices["current"].as_str() {
                client
                    .post("/v1/tts/voice", &serde_json::json!({ "value": cur }))
                    .expect("restore voice");
            }
        }
        let flip = !preload_before["value"].as_bool().unwrap_or(true);
        for r in v.update(tts::Msg::Preload(flip)) {
            run(&client, r, &mut needs, &mut fetched).expect("set preload");
        }
        assert_eq!(read(tts::PRELOAD_PATH)["value"], flip);
        client
            .post(tts::PRELOAD_PATH, &serde_json::json!({ "value": !flip }))
            .expect("restore preload");
        fetched.clear();

        // Embeddings: re-embedding goes to the labels (and answers how many),
        // the watchdog saves whole and is put back. (Switching the model is
        // not tried: it downloads one.)
        use crate::pages::settings::embeddings;
        let mut em = embeddings::State::default();
        for r in em.update(embeddings::Msg::Reembed) {
            run(&client, r, &mut needs, &mut fetched).expect("re-embed labels");
        }
        em.receive(&std::mem::take(&mut fetched), None);
        assert!(em.notice.as_ref().is_some_and(|(ok, _)| *ok), "{:?}", em.notice);
        let wd_before = read(embeddings::WATCHDOG_PATH);
        em.receive(
            &[client
                .fetch(&Fetch::get(embeddings::WATCHDOG_PATH, "emb.watchdog"))
                .expect("watchdog")],
            None,
        );
        for r in em.update(embeddings::Msg::Watchdog("timeout_secs", serde_json::json!(30))) {
            run(&client, r, &mut needs, &mut fetched).expect("save watchdog");
        }
        assert_eq!(read(embeddings::WATCHDOG_PATH)["timeout_secs"], 30);
        client
            .post(embeddings::WATCHDOG_PATH, &wd_before)
            .expect("restore watchdog");
        fetched.clear();

        // Tools: a tool setting saves the whole LLM config (put back), and
        // switching a skill off lands in the daemon's disabled list.
        use crate::pages::settings::tools;
        let llm_before = read(crate::pages::settings::llm::CONFIG_PATH);
        let mut tl = tools::State::default();
        for r in tools::on_enter() {
            run(&client, r, &mut needs, &mut fetched).expect("tools reads");
        }
        tl.receive(&std::mem::take(&mut fetched), None);
        for r in tl.update(tools::Msg::Set(vec!["retry", "base_delay_ms"], serde_json::json!(3000))) {
            run(&client, r, &mut needs, &mut fetched).expect("save tools");
        }
        let after = read(crate::pages::settings::llm::CONFIG_PATH);
        assert_eq!(after["tools"]["retry"]["base_delay_ms"], 3000);
        assert_eq!(after["model_path"], llm_before["model_path"], "the rest survives");
        client
            .post(crate::pages::settings::llm::CONFIG_PATH, &llm_before)
            .expect("restore llm config");
        let first = tl
            .skills
            .as_ref()
            .and_then(|l| l.first())
            .map(|s| s["name"].as_str().unwrap().to_string());
        if let Some(name) = first {
            for r in tl.update(tools::Msg::Skill(name.clone(), false)) {
                run(&client, r, &mut needs, &mut fetched).expect("disable skill");
            }
            assert!(
                read(tools::DISABLED_PATH)["value"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!(name))
            );
            for r in tl.update(tools::Msg::AllSkills(true)) {
                run(&client, r, &mut needs, &mut fetched).expect("enable all");
            }
            assert_eq!(read(tools::DISABLED_PATH)["value"], serde_json::json!([]));
        }
        fetched.clear();

        // Calibration: a new profile is made as named (the `{ profile }`
        // wrapper used to make a copy of the default), then deleted.
        use crate::pages::settings::calibration;
        let mut cal = calibration::State::default();
        cal.update(calibration::Msg::New);
        if let Some(p) = cal.editing.as_mut() {
            p["name"] = serde_json::json!("skill-app live test");
        }
        for r in cal.update(calibration::Msg::Save) {
            run(&client, r, &mut needs, &mut fetched).expect("create profile");
        }
        for r in cal.receive(&std::mem::take(&mut fetched)) {
            run(&client, r, &mut needs, &mut fetched).expect("make it active");
        }
        cal.receive(&std::mem::take(&mut fetched));
        let made = cal
            .profiles
            .iter()
            .flatten()
            .find(|p| p["name"] == "skill-app live test")
            .cloned()
            .expect("the profile, as named");
        let id = made["id"].as_str().unwrap().to_string();
        assert_eq!(cal.active, id, "the new profile is the active one");
        for r in cal.update(calibration::Msg::Delete(id.clone())) {
            run(&client, r, &mut needs, &mut fetched).expect("delete profile");
        }
        cal.receive(&std::mem::take(&mut fetched));
        assert!(!cal.profiles.iter().flatten().any(|p| p["id"] == id.as_str()));

        // API tokens: create (its secret comes back once), revoke, delete.
        use crate::pages::settings::tokens;
        let mut tk = tokens::State {
            name: "skill-app live test".into(),
            ..tokens::State::default()
        };
        for r in tk.update(tokens::Msg::Create) {
            run(&client, r, &mut needs, &mut fetched).expect("create token");
        }
        tk.receive(&std::mem::take(&mut fetched));
        let created = tk.created.clone().expect("the new token, with its secret");
        assert!(created["token"].as_str().is_some_and(|s| s.len() > 16));
        let id = created["id"].as_str().unwrap().to_string();
        assert!(tk.list.as_ref().unwrap().iter().any(|t| t["id"] == id));
        for r in tk.update(tokens::Msg::Revoke(id.clone())) {
            run(&client, r, &mut needs, &mut fetched).expect("revoke");
        }
        tk.receive(&std::mem::take(&mut fetched));
        let mine = |tk: &tokens::State| tk.list.as_ref().unwrap().iter().find(|t| t["id"] == id).cloned();
        assert_eq!(mine(&tk).unwrap()["revoked"], true);
        for r in tk.update(tokens::Msg::Delete(id.clone())) {
            run(&client, r, &mut needs, &mut fetched).expect("delete");
        }
        tk.receive(&std::mem::take(&mut fetched));
        assert!(mine(&tk).is_none());
    }
}
