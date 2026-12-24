// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Persistent LLM chat history — `~/.skill/chats/chat_history.duckdb`.
//!
//! Schema
//! ------
//! ```text
//! chat_sessions
//!   id         BIGINT  PRIMARY KEY  -- chat_sessions_id_seq
//!   created_at BIGINT  NOT NULL     -- unix milliseconds (UTC)
//!   model_name VARCHAR NOT NULL DEFAULT ''
//!   title      VARCHAR NOT NULL DEFAULT ''
//!   archived   BIGINT  NOT NULL DEFAULT 0
//!   params     VARCHAR NOT NULL DEFAULT ''  -- JSON generation params
//!
//! chat_messages
//!   id         BIGINT  PRIMARY KEY  -- chat_messages_id_seq
//!   session_id BIGINT  NOT NULL     -- chat_sessions.id
//!   role       TEXT    NOT NULL   -- 'user' | 'assistant'
//!   content    TEXT    NOT NULL
//!   thinking   TEXT              -- chain-of-thought (nullable)
//!   created_at BIGINT  NOT NULL   -- unix milliseconds (UTC)
//!
//! chat_tool_calls
//!   id           BIGINT  PRIMARY KEY  -- chat_tool_calls_id_seq
//!   message_id   BIGINT  NOT NULL     -- chat_messages.id
//!   tool         TEXT    NOT NULL
//!   status       TEXT    NOT NULL
//!   detail       TEXT
//!   tool_call_id TEXT
//!   args         TEXT              -- JSON-encoded arguments
//!   result       TEXT              -- JSON-encoded result
//!   created_at   BIGINT  NOT NULL   -- unix milliseconds (UTC)
//! ```

use serde::{Deserialize, Serialize};
use skill_db::params;
use std::path::Path;

const SCHEMA: skill_db::StoreSchema<'static> = skill_db::StoreSchema {
    ddl: "
    CREATE TABLE IF NOT EXISTS chat_sessions (
        id          BIGINT  PRIMARY KEY DEFAULT nextval('chat_sessions_id_seq'),
        created_at  BIGINT  NOT NULL,
        model_name  VARCHAR NOT NULL DEFAULT '',
        title       VARCHAR NOT NULL DEFAULT '',
        archived    BIGINT  NOT NULL DEFAULT 0,
        params      VARCHAR NOT NULL DEFAULT ''
    );
    CREATE TABLE IF NOT EXISTS chat_messages (
        id          BIGINT  PRIMARY KEY DEFAULT nextval('chat_messages_id_seq'),
        session_id  BIGINT  NOT NULL,
        role        VARCHAR NOT NULL,
        content     VARCHAR NOT NULL,
        thinking    VARCHAR,
        created_at  BIGINT  NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_chat_msg_session
        ON chat_messages (session_id);
    CREATE TABLE IF NOT EXISTS chat_tool_calls (
        id           BIGINT  PRIMARY KEY DEFAULT nextval('chat_tool_calls_id_seq'),
        message_id   BIGINT  NOT NULL,
        tool         VARCHAR NOT NULL,
        status       VARCHAR NOT NULL,
        detail       VARCHAR,
        tool_call_id VARCHAR,
        args         VARCHAR,
        result       VARCHAR,
        created_at   BIGINT  NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_tool_calls_message
        ON chat_tool_calls (message_id);
",
    import_tables: &["chat_sessions", "chat_messages", "chat_tool_calls"],
    sequences: &[
        ("chat_sessions_id_seq", "chat_sessions", "id"),
        ("chat_messages_id_seq", "chat_messages", "id"),
        ("chat_tool_calls_id_seq", "chat_tool_calls", "id"),
    ],
};

/// A single persisted tool call returned to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredToolCall {
    pub id: i64,
    pub message_id: i64,
    pub tool: String,
    pub status: String,
    pub detail: Option<String>,
    pub tool_call_id: Option<String>,
    pub args: Option<serde_json::Value>,
    pub result: Option<serde_json::Value>,
    pub created_at: i64,
}

/// Input struct for saving a new tool call (no auto-generated fields).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewToolCall {
    pub tool: String,
    pub status: String,
    pub detail: Option<String>,
    pub tool_call_id: Option<String>,
    pub args: Option<serde_json::Value>,
    pub result: Option<serde_json::Value>,
}

/// A single persisted chat message returned to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub id: i64,
    pub session_id: i64,
    pub role: String,
    pub content: String,
    pub thinking: Option<String>,
    pub created_at: i64,
    /// Tool calls associated with this message (populated on load).
    #[serde(default)]
    pub tool_calls: Vec<StoredToolCall>,
}

/// Summary of one session — used by the sidebar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: i64,
    /// User-supplied title, or empty if auto-titled / untitled.
    pub title: String,
    /// First 80 chars of the first user message (for sidebar preview).
    pub preview: String,
    pub created_at: i64,
    pub message_count: i64,
    /// When it was last written to (its newest message; `created_at` without).
    #[serde(default)]
    pub last_at: i64,
    /// What the sidebar calls it: the title, else its first question that is
    /// more than a greeting, else its first message (see [`label_of`]).
    #[serde(default)]
    pub label: String,
    /// Only small talk ("hey", "thanks"): folded away in the sidebar.
    #[serde(default)]
    pub trivial: bool,
}

/// Greetings and small talk: alone, they say nothing a chat is about.
pub fn is_small_talk(text: &str) -> bool {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        return true;
    }
    if words.len() > 6 {
        return false;
    }
    const SMALL: &[&str] = &[
        "hi",
        "hey",
        "hello",
        "yo",
        "hiya",
        "howdy",
        "sup",
        "thanks",
        "thank",
        "you",
        "thx",
        "ty",
        "ok",
        "okay",
        "k",
        "cool",
        "nice",
        "great",
        "good",
        "morning",
        "evening",
        "afternoon",
        "night",
        "how",
        "are",
        "u",
        "r",
        "doing",
        "is",
        "it",
        "going",
        "what's",
        "whats",
        "up",
        "there",
        "test",
        "testing",
        "bye",
        "please",
        "yes",
        "no",
        "sure",
        "lol",
        "hmm",
        "and",
        "the",
        "a",
        "i'm",
        "fine",
        "well",
        "again",
        "oh",
    ];
    words.iter().all(|w| SMALL.contains(&w.as_str()))
}

/// The sidebar's name for a chat: its `title`, else the first of its user
/// messages that is more than small talk (a line, cut at a word), else the
/// first message; and whether it is only small talk.
pub fn label_of(title: &str, user_messages: &[String]) -> (String, bool) {
    let clean = |m: &str| -> String {
        let line = m.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let mut out = String::new();
        for w in line.split_whitespace() {
            if out.chars().count() + w.chars().count() + 1 > 60 {
                out.push('…');
                break;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(w);
        }
        let mut c = out.chars();
        c.next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    let trivial = user_messages.iter().all(|m| is_small_talk(m));
    if !title.trim().is_empty() {
        return (title.trim().to_string(), trivial);
    }
    let pick = user_messages
        .iter()
        .find(|m| !is_small_talk(m))
        .or(user_messages.first());
    (pick.map(|m| clean(m)).unwrap_or_default(), trivial)
}

/// Thin wrapper around a DuckDB [`Connection`] for chat history I/O.
pub struct ChatStore {
    conn: skill_db::Conn,
}

impl ChatStore {
    /// Open (or create) the chat history database inside `skill_dir/chats/`.
    /// Returns `None` on any error so callers can degrade gracefully.
    ///
    /// A pre-DuckDB `chats/chat_history.sqlite` (or the even older
    /// `skill_dir/chat_history.sqlite`) is imported once and kept as `.bak`.
    pub fn open(skill_dir: &Path) -> Option<Self> {
        let chats_dir = skill_dir.join("chats");
        if let Err(e) = std::fs::create_dir_all(&chats_dir) {
            llm_log!("chat_store", "failed to create {}: {e}", chats_dir.display());
            return None;
        }

        // Oldest layout: the SQLite file sat in skill_dir itself. Move it next
        // to the new database so the one-time DuckDB import picks it up.
        let db_path = chats_dir.join("chat_history.duckdb");
        let legacy_root = skill_dir.join("chat_history.sqlite");
        let legacy = skill_db::legacy_sqlite_path(&db_path);
        if legacy_root.exists() && !legacy.exists() && !db_path.exists() {
            if let Err(e) = std::fs::rename(&legacy_root, &legacy) {
                llm_log!(
                    "chat_store",
                    "migration rename {} -> {} failed: {e}",
                    legacy_root.display(),
                    legacy.display()
                );
            } else {
                for suffix in &["-wal", "-shm"] {
                    let src = skill_dir.join(format!("chat_history.sqlite{suffix}"));
                    let dst = chats_dir.join(format!("chat_history.sqlite{suffix}"));
                    let _ = std::fs::rename(&src, &dst);
                }
            }
        }

        match skill_db::open_store(&db_path, &SCHEMA) {
            Ok(conn) => Some(ChatStore { conn }),
            Err(e) => {
                llm_log!("chat_store", "failed to open {}: {e:#}", db_path.display());
                None
            }
        }
    }

    // ── Session list / rename / delete ────────────────────────────────────────

    /// Return all non-archived sessions newest-first, with preview text and message count.
    /// Each session's label and whether it is small talk, from its first few
    /// questions (one read for all).
    fn label_sessions(&mut self, out: &mut [SessionSummary]) {
        let mut asked: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();
        if let Some(oldest) = out.iter().map(|s| s.id).min() {
            if let Ok(mut q) = self.conn.prepare(
                "SELECT session_id, content FROM (
                     SELECT session_id, content,
                            ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY id) AS n
                     FROM chat_messages WHERE role = 'user' AND session_id >= ?1
                 ) WHERE n <= 6 ORDER BY session_id, n",
            ) {
                let rows = q.query_map(params![oldest], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)));
                for (id, text) in rows.into_iter().flatten().flatten() {
                    asked.entry(id).or_default().push(text);
                }
            }
        }
        for s in out.iter_mut() {
            let (label, trivial) = label_of(&s.title, asked.get(&s.id).map(Vec::as_slice).unwrap_or(&[]));
            s.label = if label.is_empty() { s.preview.clone() } else { label };
            s.trivial = trivial;
        }
    }

    pub fn list_sessions(&mut self) -> Vec<SessionSummary> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT
                 s.id,
                 COALESCE(s.title, '') AS title,
                 COALESCE(
                     SUBSTR(
                         (SELECT content FROM chat_messages
                          WHERE session_id = s.id AND role = 'user'
                          ORDER BY id ASC LIMIT 1),
                         1, 80
                     ), ''
                 ) AS preview,
                 s.created_at,
                 (SELECT COUNT(*) FROM chat_messages WHERE session_id = s.id)
                     AS message_count,
                 COALESCE((SELECT MAX(created_at) FROM chat_messages WHERE session_id = s.id), s.created_at)
                     AS last_at
             FROM chat_sessions s
             WHERE COALESCE(s.archived, 0) = 0
             ORDER BY s.id DESC
             LIMIT 300",
        ) else {
            return Vec::new();
        };
        let mut out: Vec<SessionSummary> = stmt
            .query_map([], |row| {
                Ok(SessionSummary {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    preview: row.get(2)?,
                    created_at: row.get(3)?,
                    message_count: row.get(4)?,
                    last_at: row.get(5)?,
                    label: String::new(),
                    trivial: false,
                })
            })
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default();
        drop(stmt);
        self.label_sessions(&mut out);
        out
    }

    /// Get per-session generation params as a JSON string (empty = use defaults).
    pub fn get_session_params(&self, id: i64) -> String {
        self.conn
            .query_row(
                "SELECT COALESCE(params, '') FROM chat_sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .unwrap_or_default()
    }

    /// Save per-session generation params (JSON string).
    pub fn set_session_params(&mut self, id: i64, params_json: &str) {
        let _ = self.conn.execute(
            "UPDATE chat_sessions SET params = ?1 WHERE id = ?2",
            params![params_json, id],
        );
    }

    /// Set a custom title for a session.
    pub fn rename_session(&mut self, id: i64, title: &str) {
        let _ = self
            .conn
            .execute("UPDATE chat_sessions SET title = ?1 WHERE id = ?2", params![title, id]);
    }

    /// Delete a session, its messages and their tool calls.
    pub fn delete_session(&mut self, id: i64) {
        let _ = self.conn.execute(
            "DELETE FROM chat_tool_calls WHERE message_id IN (SELECT id FROM chat_messages WHERE session_id = ?1)",
            params![id],
        );
        let _ = self
            .conn
            .execute("DELETE FROM chat_messages WHERE session_id = ?1", params![id]);
        let _ = self
            .conn
            .execute("DELETE FROM chat_sessions WHERE id = ?1", params![id]);
    }

    /// Archive a session (soft-delete).
    pub fn archive_session(&mut self, id: i64) {
        let _ = self
            .conn
            .execute("UPDATE chat_sessions SET archived = 1 WHERE id = ?1", params![id]);
    }

    /// Unarchive (restore) a session.
    pub fn unarchive_session(&mut self, id: i64) {
        let _ = self
            .conn
            .execute("UPDATE chat_sessions SET archived = 0 WHERE id = ?1", params![id]);
    }

    /// Return all archived sessions newest-first.
    pub fn list_archived_sessions(&mut self) -> Vec<SessionSummary> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT
                 s.id,
                 COALESCE(s.title, '') AS title,
                 COALESCE(
                     SUBSTR(
                         (SELECT content FROM chat_messages
                          WHERE session_id = s.id AND role = 'user'
                          ORDER BY id ASC LIMIT 1),
                         1, 80
                     ), ''
                 ) AS preview,
                 s.created_at,
                 (SELECT COUNT(*) FROM chat_messages WHERE session_id = s.id)
                     AS message_count,
                 COALESCE((SELECT MAX(created_at) FROM chat_messages WHERE session_id = s.id), s.created_at)
                     AS last_at
             FROM chat_sessions s
             WHERE s.archived = 1
             ORDER BY s.id DESC
             LIMIT 300",
        ) else {
            return Vec::new();
        };
        let mut out: Vec<SessionSummary> = stmt
            .query_map([], |row| {
                Ok(SessionSummary {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    preview: row.get(2)?,
                    created_at: row.get(3)?,
                    message_count: row.get(4)?,
                    last_at: row.get(5)?,
                    label: String::new(),
                    trivial: false,
                })
            })
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default();
        drop(stmt);
        self.label_sessions(&mut out);
        out
    }

    /// Return the `id` of the most recent session, creating a fresh one if
    /// none exists yet.
    pub fn get_or_create_last_session(&mut self) -> i64 {
        let existing: Option<i64> = self
            .conn
            .query_row("SELECT id FROM chat_sessions ORDER BY id DESC LIMIT 1", [], |row| {
                row.get(0)
            })
            .ok();
        existing.unwrap_or_else(|| self.new_session_inner(""))
    }

    /// Create a new session and return its `id`.
    pub fn new_session(&mut self) -> i64 {
        self.new_session_inner("")
    }

    fn new_session_inner(&mut self, model_name: &str) -> i64 {
        let now = unix_ms();
        self.conn
            .query_row(
                "INSERT INTO chat_sessions (created_at, model_name) VALUES (?1, ?2) RETURNING id",
                params![now, model_name],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }

    /// Append a message to the given session.  Returns the new row id.
    pub fn save_message(&mut self, session_id: i64, role: &str, content: &str, thinking: Option<&str>) -> i64 {
        self.save_message_with_tools(session_id, role, content, thinking, &[])
    }

    /// Append a message with associated tool calls to the given session.
    /// Returns the new message row id.
    pub fn save_message_with_tools(
        &mut self,
        session_id: i64,
        role: &str,
        content: &str,
        thinking: Option<&str>,
        tool_calls: &[NewToolCall],
    ) -> i64 {
        let now = unix_ms();
        let msg_id = match self.conn.query_row(
            "INSERT INTO chat_messages \
             (session_id, role, content, thinking, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
            params![session_id, role, content, thinking, now],
            |row| row.get::<_, i64>(0),
        ) {
            Ok(id) => {
                llm_log!(
                    "chat_store",
                    "save_message OK: session={session_id} role={role} id={id} content_len={}",
                    content.len()
                );
                id
            }
            Err(e) => {
                llm_log!(
                    "chat_store",
                    "save_message FAILED: session={session_id} role={role} error={e}"
                );
                return 0;
            }
        };

        // Persist associated tool calls.
        for tc in tool_calls {
            let args_json = tc.args.as_ref().map(std::string::ToString::to_string);
            let result_json = tc.result.as_ref().map(std::string::ToString::to_string);
            if let Err(e) = self.conn.execute(
                "INSERT INTO chat_tool_calls \
                 (message_id, tool, status, detail, tool_call_id, args, result, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    msg_id,
                    tc.tool,
                    tc.status,
                    tc.detail,
                    tc.tool_call_id,
                    args_json,
                    result_json,
                    now
                ],
            ) {
                llm_log!(
                    "chat_store",
                    "save_tool_call FAILED: msg={msg_id} tool={} error={e}",
                    tc.tool
                );
            }
        }

        msg_id
    }

    /// Save tool calls associated with a message.  `message_id` must reference
    /// an existing row in `chat_messages`.
    pub fn save_tool_calls(&mut self, message_id: i64, tool_calls: &[StoredToolCall]) {
        let now = unix_ms();
        for tc in tool_calls {
            let args_json = tc.args.as_ref().map(std::string::ToString::to_string);
            let result_json = tc.result.as_ref().map(std::string::ToString::to_string);
            if let Err(e) = self.conn.execute(
                "INSERT INTO chat_tool_calls \
                 (message_id, tool, status, detail, tool_call_id, args, result, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    message_id,
                    tc.tool,
                    tc.status,
                    tc.detail,
                    tc.tool_call_id,
                    args_json,
                    result_json,
                    now,
                ],
            ) {
                llm_log!(
                    "chat_store",
                    "save_tool_call FAILED: message_id={message_id} tool={} error={e}",
                    tc.tool
                );
            }
        }
    }

    /// Questions asked before, in every conversation (archived too): each
    /// once, newest first, those starting with `filter` before those only
    /// containing it (case-insensitive; empty = all). Long pastes are left
    /// out — a question is what is offered again.
    pub fn recent_questions(&mut self, filter: &str, limit: usize) -> Vec<String> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT content FROM (
                 SELECT TRIM(content) AS content, MAX(id) AS last
                 FROM chat_messages
                 WHERE role = 'user'
                   AND LENGTH(TRIM(content)) BETWEEN 2 AND 300
                   AND (?1 = '' OR STRPOS(LOWER(content), LOWER(?1)) > 0)
                 GROUP BY TRIM(content)
             )
             ORDER BY STARTS_WITH(LOWER(content), LOWER(?1)) DESC, last DESC
             LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let limit = i64::try_from(limit.min(500)).unwrap_or(500);
        stmt.query_map(params![filter.trim(), limit], |row| row.get::<_, String>(0))
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default()
    }

    /// The user's questions with how many times each was asked, most asked
    /// first (then the newest): what the Ask box offers before anything is
    /// typed, and how much a question's own history counts for it.
    pub fn question_counts(&mut self, limit: usize) -> Vec<(String, u32)> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT TRIM(content) AS content, COUNT(*) AS times, MAX(id) AS last
             FROM chat_messages
             WHERE role = 'user' AND LENGTH(TRIM(content)) BETWEEN 2 AND 300
             GROUP BY TRIM(content)
             ORDER BY times DESC, last DESC
             LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let limit = i64::try_from(limit.min(1000)).unwrap_or(1000);
        stmt.query_map(params![limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                u32::try_from(row.get::<_, i64>(1)?).unwrap_or(u32::MAX),
            ))
        })
        .map(|rows| rows.filter_map(std::result::Result::ok).collect())
        .unwrap_or_default()
    }

    /// Load all messages for a session in insertion order, including tool calls.
    pub fn load_session(&mut self, session_id: i64) -> Vec<StoredMessage> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, session_id, role, content, thinking, created_at \
             FROM chat_messages WHERE session_id = ?1 ORDER BY id ASC",
        ) else {
            return Vec::new();
        };
        let mut messages: Vec<StoredMessage> = stmt
            .query_map(params![session_id], |row| {
                Ok(StoredMessage {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    role: row.get(2)?,
                    content: row.get(3)?,
                    thinking: row.get(4)?,
                    created_at: row.get(5)?,
                    tool_calls: Vec::new(),
                })
            })
            .map(|rows| rows.filter_map(std::result::Result::ok).collect())
            .unwrap_or_default();

        // Load tool calls for all messages in this session in one query.
        if !messages.is_empty() {
            let sql = "SELECT id, message_id, tool, status, detail, tool_call_id, args, result, created_at \
                       FROM chat_tool_calls \
                       WHERE message_id IN (SELECT id FROM chat_messages WHERE session_id = ?1) \
                       ORDER BY id ASC";
            if let Ok(mut tc_stmt) = self.conn.prepare(sql) {
                if let Ok(rows) = tc_stmt.query_map(params![session_id], |row| {
                    let args_str: Option<String> = row.get(6)?;
                    let result_str: Option<String> = row.get(7)?;
                    Ok(StoredToolCall {
                        id: row.get(0)?,
                        message_id: row.get(1)?,
                        tool: row.get(2)?,
                        status: row.get(3)?,
                        detail: row.get(4)?,
                        tool_call_id: row.get(5)?,
                        args: args_str.and_then(|s| serde_json::from_str(&s).ok()),
                        result: result_str.and_then(|s| serde_json::from_str(&s).ok()),
                        created_at: row.get(8)?,
                    })
                }) {
                    // Build a map from message_id → Vec<StoredToolCall>
                    let mut tc_map: std::collections::HashMap<i64, Vec<StoredToolCall>> =
                        std::collections::HashMap::new();
                    for tc in rows.filter_map(std::result::Result::ok) {
                        tc_map.entry(tc.message_id).or_default().push(tc);
                    }
                    for msg in &mut messages {
                        if let Some(tcs) = tc_map.remove(&msg.id) {
                            msg.tool_calls = tcs;
                        }
                    }
                }
            }
        }

        messages
    }
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn small_talk_is_told_from_questions() {
        for t in ["hey", "Hey, how are you?", "thanks!", "ok", "good morning", "hi there"] {
            assert!(is_small_talk(t), "{t}");
        }
        for t in [
            "how to focus?",
            "How focused am I?",
            "hey, summarize my day",
            "Why am I tired?",
        ] {
            assert!(!is_small_talk(t), "{t}");
        }
    }

    #[test]
    fn a_chat_is_named_by_its_first_real_question() {
        let m = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            label_of("", &m(&["hey", "how focused was i this morning?"])),
            ("How focused was i this morning?".into(), false)
        );
        assert_eq!(label_of("", &m(&["hey", "thanks"])), ("Hey".into(), true));
        assert_eq!(label_of("My title", &m(&["hey"])), ("My title".into(), true));
        let long = "please compare my focus today with yesterday and the whole of last week in detail";
        let (l, _) = label_of("", &m(&[long]));
        assert!(l.ends_with('…') && l.chars().count() <= 61, "{l}");
        assert_eq!(label_of("", &[]), (String::new(), true));
    }

    #[test]
    fn sessions_carry_their_label_and_last_use() {
        let tmp = std::env::temp_dir().join(format!("skill_chat_labels_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        let mut store = ChatStore::open(&tmp).expect("store");
        let a = store.new_session();
        store.save_message(a, "user", "hey", None);
        store.save_message(a, "assistant", "Hi!", None);
        let b = store.new_session();
        store.save_message(b, "user", "hello", None);
        store.save_message(b, "user", "why am I tired today?", None);
        let list = store.list_sessions();
        let find = |id| list.iter().find(|s| s.id == id).unwrap();
        assert_eq!((find(a).label.as_str(), find(a).trivial), ("Hey", true));
        assert_eq!(
            (find(b).label.as_str(), find(b).trivial),
            ("Why am I tired today?", false)
        );
        assert!(find(b).last_at >= find(b).created_at);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn question_counts_put_the_most_asked_first() {
        let tmp = std::env::temp_dir().join(format!("skill_chat_counts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        let mut store = ChatStore::open(&tmp).expect("store");
        let a = store.new_session();
        store.save_message(a, "user", "How focused am I?", None);
        store.save_message(a, "assistant", "How focused am I?", None);
        store.save_message(a, "user", "Why am I tired?", None);
        store.save_message(a, "user", " How focused am I? ", None);
        store.save_message(a, "user", "Am I stressed?", None);
        assert_eq!(
            store.question_counts(10),
            [
                ("How focused am I?".to_string(), 2),
                ("Am I stressed?".into(), 1),
                ("Why am I tired?".into(), 1)
            ]
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn recent_questions_are_distinct_newest_first_prefix_first() {
        let tmp = std::env::temp_dir().join(format!("skill_chat_questions_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        let mut store = ChatStore::open(&tmp).expect("store");
        let a = store.new_session();
        store.save_message(a, "user", "How focused am I?", None);
        store.save_message(a, "assistant", "How focused: 80", None);
        store.save_message(a, "user", "Why am I tired?", None);
        let b = store.new_session();
        store.save_message(b, "user", "  How focused am I?  ", None); // again, later
        store.save_message(b, "user", "Am I focused now?", None);
        store.save_message(b, "user", &"x".repeat(400), None); // a paste

        assert_eq!(
            store.recent_questions("", 10),
            ["Am I focused now?", "How focused am I?", "Why am I tired?"]
        );
        // Starting with the text first, then containing it; any case.
        assert_eq!(store.recent_questions("how foc", 10), ["How focused am I?"]);
        assert_eq!(
            store.recent_questions("FOCUSED", 10),
            ["Am I focused now?", "How focused am I?"]
        );
        assert_eq!(
            store.recent_questions("am", 10),
            ["Am I focused now?", "How focused am I?", "Why am I tired?"]
        );
        assert_eq!(store.recent_questions("", 1).len(), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_save_and_load_messages() {
        let tmp = std::env::temp_dir().join("skill_chat_store_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);

        let mut store = ChatStore::open(&tmp).expect("failed to open store");

        // Create a session
        let session_id = store.new_session();
        assert!(session_id > 0, "session id should be positive, got {}", session_id);

        // Save a user message
        let msg_id = store.save_message(session_id, "user", "Hello world", None);
        assert!(msg_id > 0, "user msg id should be positive, got {}", msg_id);

        // Save an assistant message with thinking
        let msg_id2 = store.save_message(session_id, "assistant", "Hi there!", Some("thinking..."));
        assert!(msg_id2 > msg_id, "assistant msg id should be greater");

        // Load and verify
        let msgs = store.load_session(session_id);
        assert_eq!(msgs.len(), 2, "expected 2 messages, got {}", msgs.len());
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].content, "Hello world");
        assert!(msgs[0].thinking.is_none());
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[1].content, "Hi there!");
        assert_eq!(msgs[1].thinking.as_deref(), Some("thinking..."));

        // Save with thinking = None (like the frontend does)
        let msg_id3 = store.save_message(session_id, "user", "test message", None);
        assert!(msg_id3 > 0);
        let msgs = store.load_session(session_id);
        assert_eq!(msgs.len(), 3);

        // Cleanup
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn temp_store() -> (PathBuf, ChatStore) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CTR: AtomicU64 = AtomicU64::new(0);
        let id = CTR.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!("skill_chat_test_{}_{}", std::process::id(), id));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        let store = ChatStore::open(&tmp).expect("open store");
        (tmp, store)
    }

    #[test]
    fn list_sessions_empty() {
        let (tmp, mut store) = temp_store();
        let sessions = store.list_sessions();
        assert!(sessions.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn list_sessions_after_create() {
        let (tmp, mut store) = temp_store();
        let id1 = store.new_session();
        let id2 = store.new_session();
        let sessions = store.list_sessions();
        assert_eq!(sessions.len(), 2);
        // Newest first
        assert_eq!(sessions[0].id, id2);
        assert_eq!(sessions[1].id, id1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn delete_session_removes_messages() {
        let (tmp, mut store) = temp_store();
        let sid = store.new_session();
        store.save_message(sid, "user", "test", None);
        store.save_message(sid, "assistant", "reply", None);
        assert_eq!(store.load_session(sid).len(), 2);

        store.delete_session(sid);
        assert_eq!(store.load_session(sid).len(), 0);
        assert!(!store.list_sessions().iter().any(|s| s.id == sid));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rename_session() {
        let (tmp, mut store) = temp_store();
        let sid = store.new_session();
        store.rename_session(sid, "My Chat");
        let sessions = store.list_sessions();
        assert_eq!(sessions[0].title, "My Chat");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn get_or_create_last_returns_existing() {
        let (tmp, mut store) = temp_store();
        let id1 = store.new_session();
        store.save_message(id1, "user", "first", None);
        let id2 = store.new_session();
        store.save_message(id2, "user", "second", None);
        let last = store.get_or_create_last_session();
        assert_eq!(last, id2);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn save_and_load_tool_calls() {
        let (tmp, mut store) = temp_store();
        let sid = store.new_session();
        let mid = store.save_message(sid, "assistant", "Let me search.", None);

        let tc = StoredToolCall {
            id: 0,
            message_id: mid,
            tool: "web_search".into(),
            status: "ok".into(),
            detail: Some("Found 5 results".into()),
            tool_call_id: Some("call_123".into()),
            args: Some(serde_json::json!({"query": "rust programming"})),
            result: Some(serde_json::json!({"count": 5})),
            created_at: 0,
        };
        store.save_tool_calls(mid, &[tc]);

        let msgs = store.load_session(sid);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].tool_calls.len(), 1);
        assert_eq!(msgs[0].tool_calls[0].tool, "web_search");
        assert_eq!(msgs[0].tool_calls[0].status, "ok");
        assert_eq!(msgs[0].tool_calls[0].tool_call_id.as_deref(), Some("call_123"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archive_and_unarchive() {
        let (tmp, mut store) = temp_store();
        let sid = store.new_session();
        store.save_message(sid, "user", "test", None);

        // Initially not archived
        let active = store.list_sessions();
        assert_eq!(active.len(), 1);

        // Archive
        store.archive_session(sid);
        let active = store.list_sessions();
        assert!(active.is_empty());
        let archived = store.list_archived_sessions();
        assert_eq!(archived.len(), 1);

        // Unarchive
        store.unarchive_session(sid);
        let active = store.list_sessions();
        assert_eq!(active.len(), 1);
        let archived = store.list_archived_sessions();
        assert!(archived.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn session_params_roundtrip() {
        let (tmp, mut store) = temp_store();
        let sid = store.new_session();
        let params = r#"{"temperature":0.7,"top_p":0.9}"#;
        store.set_session_params(sid, params);
        let loaded = store.get_session_params(sid);
        assert_eq!(loaded, params);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
