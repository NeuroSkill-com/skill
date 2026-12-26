// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Tool-definition injection into system prompts.
//!
//! llama.cpp local models do not always have native function-calling support;
//! we inject a system prompt block that lists available tools, their JSON
//! Schema parameters, and the exact format the model should use to call them.

use super::types::Tool;
use serde_json::Value;

/// Prompt-injection options for tool calling behavior.
#[derive(Clone, Debug)]
pub struct ToolPromptOptions {
    /// Prefer OpenAI-style `tool_calls` JSON when possible.
    pub prefer_native_tool_calling: bool,
    /// Chat behavior mode (`automatic`, `chat`, `query`).
    pub chat_mode: Option<String>,
    /// Refusal response in strict query mode when evidence is missing.
    pub query_refusal_response: Option<String>,
}

impl Default for ToolPromptOptions {
    fn default() -> Self {
        Self {
            prefer_native_tool_calling: true,
            chat_mode: None,
            query_refusal_response: None,
        }
    }
}

/// Inject tool definitions and calling instructions into the system prompt.
pub fn inject_tools_into_system_prompt(messages: &mut Vec<Value>, tools: &[Tool], n_ctx: usize) {
    inject_tools_into_system_prompt_with_options(messages, tools, n_ctx, &ToolPromptOptions::default());
}

/// Inject tool definitions and calling instructions into the system prompt
/// with advanced behavior options.
pub fn inject_tools_into_system_prompt_with_options(
    messages: &mut Vec<Value>,
    tools: &[Tool],
    n_ctx: usize,
    options: &ToolPromptOptions,
) {
    if tools.is_empty() {
        return;
    }

    let compact = n_ctx > 0 && n_ctx <= 2048;

    let mut tool_block = if compact {
        build_compact_tool_block(tools, options)
    } else {
        build_full_tool_block(tools, options)
    };

    tool_block.push_str(&build_os_context(tools));

    let has_system = messages.first().and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("system");

    if has_system {
        if let Some(content) = messages[0].get_mut("content").and_then(|c| c.as_str()) {
            let merged = format!("{tool_block}\n\n{content}");
            messages[0]["content"] = Value::String(merged);
        }
    } else {
        messages.insert(
            0,
            serde_json::json!({
                "role":    "system",
                "content": tool_block,
            }),
        );
    }
}

// ── Internal helpers ──────────────────────────────────────────────────────────

/// Build a compact tool block for very small context windows (<= 2048 tokens).
fn build_compact_tool_block(tools: &[Tool], options: &ToolPromptOptions) -> String {
    let mut names = Vec::new();
    for t in tools {
        let name = &t.function.name;
        let params: Vec<String> = t
            .function
            .parameters
            .as_ref()
            .and_then(|p| p.get("properties"))
            .and_then(|p| p.as_object())
            .map(|props| props.keys().cloned().collect())
            .unwrap_or_default();
        if params.is_empty() {
            names.push(name.to_string());
        } else {
            names.push(format!("{name}({})", params.join(",")));
        }
    }
    let mode_hint = match options.chat_mode.as_deref() {
        Some("query") => format!(
            "\nMode: query (strict grounding). If you cannot get evidence from tools, reply exactly with: {}",
            options
                .query_refusal_response
                .as_deref()
                .unwrap_or("I can’t answer that reliably without tool-backed evidence for this query.")
        ),
        Some("chat") => "\nMode: chat (free-form). Tools are optional when not needed.".to_string(),
        _ => "\nMode: automatic. Use tools when they materially improve correctness.".to_string(),
    };

    let call_format = if options.prefer_native_tool_calling {
        "Preferred format: {\"tool_calls\":[{\"type\":\"function\",\"function\":{\"name\":\"<tool>\",\"arguments\":{...}}}]}\nFallback accepted: [TOOL_CALL]{\"name\":\"<tool>\",\"arguments\":{...}}[/TOOL_CALL]"
    } else {
        "Format: [TOOL_CALL]{\"name\":\"<tool>\",\"arguments\":{...}}[/TOOL_CALL]"
    };

    format!(
        r#"Tools: {}
ALWAYS use tools when applicable. Do NOT show commands in code blocks — call them.
{}
Examples:
{}Wait for results. Do NOT fabricate results.{}"#,
        names.join(", "),
        call_format,
        compact_examples(tools),
        mode_hint
    )
}

/// Build the full tool block with descriptions, parameter docs, and examples.
fn build_full_tool_block(tools: &[Tool], options: &ToolPromptOptions) -> String {
    let mut tool_lines = String::new();
    for t in tools {
        let name = &t.function.name;
        let desc = t.function.description.as_deref().unwrap_or("");
        tool_lines.push_str(&format!("- **{name}**: {desc}\n"));

        if let Some(ref params) = t.function.parameters {
            if let Some(props) = params.get("properties").and_then(|p| p.as_object()) {
                let required: Vec<&str> = params
                    .get("required")
                    .and_then(|r| r.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                for (pname, pval) in props {
                    let ptype = pval.get("type").and_then(|t| t.as_str()).unwrap_or("any");
                    let pdesc = pval.get("description").and_then(|d| d.as_str()).unwrap_or("");
                    let req_marker = if required.contains(&pname.as_str()) {
                        " (required)"
                    } else {
                        " (optional)"
                    };
                    tool_lines.push_str(&format!("  - `{pname}` ({ptype}{req_marker}): {pdesc}\n"));
                }
            }
        }
    }

    let mode_policy = match options.chat_mode.as_deref() {
        Some("query") => format!(
            "\n## Query mode policy (strict grounding)\n- Only answer using tool-backed evidence from this turn.\n- If no relevant tool evidence is available, reply exactly with:\n\"{}\"\n- Do not use unstated prior knowledge in this mode.",
            options
                .query_refusal_response
                .as_deref()
                .unwrap_or("I can’t answer that reliably without tool-backed evidence for this query.")
        ),
        Some("chat") => "\n## Chat mode policy\n- You may answer conversationally without tools when appropriate.\n- Use tools when they improve correctness or provide requested actions.".to_string(),
        _ => "\n## Automatic mode policy\n- Prefer tool use for actions and factual verification.\n- You may answer directly when no tool is needed.".to_string(),
    };

    // Small models read "You MUST use tools" + tool-only examples as "every
    // question needs a tool" (Qwen3.5-0.8B answered "capital of France?" by
    // calling `location` → "San Jose"). Show direct answers too, except in
    // query mode, which must stay tool-grounded.
    let direct_examples = if options.chat_mode.as_deref() == Some("query") {
        ""
    } else {
        "User: \"What is the capital of France?\"\nAssistant: Paris.\n\nUser: \"What is 17 * 3?\"\nAssistant: 51.\n(General knowledge, definitions and arithmetic need NO tool, not even `date`: answer directly. The `location` tool returns where the USER is — never call it for questions about other places.)\n\n"
    };

    let tool_examples = full_examples(tools);

    let native_hint = if options.prefer_native_tool_calling {
        "\n## Native + fallback tool-call formats\nPreferred: OpenAI-style `tool_calls` JSON object.\nFallback: `[TOOL_CALL]{...}[/TOOL_CALL]` blocks.\nIf one format fails, immediately retry the other."
    } else {
        ""
    };

    format!(
        r#"# Tools

You have access to the following tools:

{tool_lines}
## IMPORTANT: You MUST use tools — do NOT just show commands

When the user asks you to do something that requires a tool (run a command, read a file, check the time, search the web, etc.), you MUST actually call the tool using the format below. NEVER just show the command or code in a code block — that does nothing. You must emit a [TOOL_CALL] block so the system executes it for you.

## How to call a tool

Output a tool-call block in exactly this format:

[TOOL_CALL]{{"name":"<tool_name>","arguments":{{"<param>":"<value>"}}}}[/TOOL_CALL]

Rules:
- The JSON inside [TOOL_CALL]…[/TOOL_CALL] MUST be valid JSON on a single line.
- You may call multiple tools by emitting multiple [TOOL_CALL]…[/TOOL_CALL] blocks.
- A request with several parts ("X, then Y", "X and Y") needs a tool call for EACH part that needs one. Emit them all in the same reply, then answer every part.
- After emitting tool calls, STOP generating and wait. The system will execute the tool(s) and provide results in a follow-up message.
- Use the tool results to formulate your final answer to the user.
- Do NOT fabricate or guess tool results. Always call the tool and use the actual result.
- Do NOT describe what you would do — actually call the tool.
- Do NOT show commands in code blocks (```bash ...```) — use [TOOL_CALL] instead.
- If the user asks to list files, run a command, check something, etc. — ALWAYS use the appropriate tool.

## Examples

{direct_examples}{tool_examples}{mode_policy}
{native_hint}"#
    )
}

/// Build a short OS/environment context line for the tool prompt.
fn build_os_context(tools: &[Tool]) -> String {
    let has_shell_or_fs = tools.iter().any(|t| {
        matches!(
            t.function.name.as_str(),
            "bash" | "read_file" | "write_file" | "edit_file" | "search_output"
        )
    });
    if !has_shell_or_fs {
        return String::new();
    }

    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    let arch = std::env::consts::ARCH;
    let home = dirs::home_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "~".into());
    let shell = if cfg!(target_os = "windows") {
        "PowerShell"
    } else {
        "bash"
    };

    format!("\n\nSystem: {os} ({arch}), shell: {shell}, home: {home}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod prompt_budget_tests {
    use super::*;
    use crate::defs::builtin_llm_tools;

    /// Roughly 4 characters per token for English prose with JSON — close
    /// enough to reason about a prompt budget, and it never under-counts
    /// badly enough to hide a regression.
    fn approx_tokens(s: &str) -> usize {
        s.len().div_ceil(4)
    }

    /// The tool block must come **first**, ahead of the caller's own system
    /// prompt — and the skills block is appended last by the orchestrator.
    ///
    /// That ordering is not cosmetic. The tool block is identical on every
    /// turn while the skills block is re-selected per message, so
    /// stable-then-varying is the only layout a prompt-prefix KV cache can
    /// reuse anything from. Measured on this machine, prefill runs at
    /// ~2.1 ms/token, so the ~1,800-token tool block is ~3.8 s of every
    /// turn's time-to-first-token sitting in a reusable prefix.
    ///
    /// Nothing caches it today; this test exists so the precondition is still
    /// true when something does.
    /// A client's own tools (VS Code's chat) must not be taught calls to the
    /// app's built-in ones: shown `skill` examples, the model called `skill`.
    #[test]
    fn examples_only_name_tools_that_are_offered() {
        let tool: Tool = serde_json::from_value(serde_json::json!({
            "type": "function",
            "function": {
                "name": "search_text",
                "description": "Search the workspace",
                "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]},
            },
        }))
        .unwrap();
        for n_ctx in [2048, 8192] {
            let mut messages = vec![serde_json::json!({"role": "user", "content": "hi"})];
            inject_tools_into_system_prompt_with_options(
                &mut messages,
                std::slice::from_ref(&tool),
                n_ctx,
                &ToolPromptOptions::default(),
            );
            let prompt = messages[0]["content"].as_str().unwrap();
            for builtin in ["\"skill\"", "\"bash\"", "\"date\"", "\"web_search\"", "\"location\""] {
                assert!(
                    !prompt.contains(builtin),
                    "n_ctx {n_ctx}: {builtin} in a prompt offering only search_text"
                );
            }
            assert!(
                prompt.contains(r#"{"name":"search_text","arguments":{"query":"<query>"}}"#),
                "n_ctx {n_ctx}: an example made from the offered tool"
            );
        }
        // The built-in set still gets its examples.
        let mut messages = vec![serde_json::json!({"role": "user", "content": "hi"})];
        inject_tools_into_system_prompt_with_options(
            &mut messages,
            &builtin_llm_tools(),
            8192,
            &ToolPromptOptions::default(),
        );
        assert!(messages[0]["content"]
            .as_str()
            .unwrap()
            .contains(r#"{"name":"date","arguments":{}}"#));
    }

    #[test]
    fn the_stable_tool_block_precedes_the_callers_system_prompt() {
        let tools = builtin_llm_tools();
        let mut messages = vec![serde_json::json!({
            "role": "system",
            "content": "CALLER_SYSTEM_PROMPT_MARKER",
        })];
        inject_tools_into_system_prompt_with_options(&mut messages, &tools, 8192, &ToolPromptOptions::default());

        let merged = messages[0]["content"].as_str().unwrap();
        let caller_at = merged.find("CALLER_SYSTEM_PROMPT_MARKER").expect("caller prompt kept");
        assert!(
            caller_at > 0,
            "the tool block must precede the caller's prompt, not follow it"
        );
        // And the tools really are in the prefix, not merely somewhere earlier.
        assert!(
            merged[..caller_at].contains("read_file"),
            "tool definitions belong in the stable prefix"
        );
    }

    #[test]
    fn report_tool_prompt_size() {
        let tools = builtin_llm_tools();
        let opts = ToolPromptOptions::default();

        let full = {
            let mut b = build_full_tool_block(&tools, &opts);
            b.push_str(&build_os_context(&tools));
            b
        };
        let compact = {
            let mut b = build_compact_tool_block(&tools, &opts);
            b.push_str(&build_os_context(&tools));
            b
        };

        eprintln!("tools:   {}", tools.len());
        eprintln!("full:    {} chars ≈ {} tokens", full.len(), approx_tokens(&full));
        eprintln!("compact: {} chars ≈ {} tokens", compact.len(), approx_tokens(&compact));
        eprintln!(
            "ratio:   compact is {:.0}% of full",
            100.0 * compact.len() as f64 / full.len() as f64
        );
    }
}

/// Worked examples for the full block, each shown only when every tool it
/// calls is offered: a client's own tools must not be taught calls to the
/// app's built-in ones (VS Code's chat was shown `skill` and called it). With
/// none of them offered, one example is made from the first tool.
fn full_examples(tools: &[Tool]) -> String {
    const EXAMPLES: &[(&[&str], &str)] = &[
        (&["date"], "User: \"What time is it?\"\nAssistant: [TOOL_CALL]{\"name\":\"date\",\"arguments\":{}}[/TOOL_CALL]\n\n"),
        (&["bash"], "User: \"How much disk space is left?\"\nAssistant: [TOOL_CALL]{\"name\":\"bash\",\"arguments\":{\"command\":\"df -h\"}}[/TOOL_CALL]\n\nUser: \"What files are on my desktop?\"\nAssistant: [TOOL_CALL]{\"name\":\"bash\",\"arguments\":{\"command\":\"ls ~/Desktop/\"}}[/TOOL_CALL]\n\n"),
        (&["read_file"], "User: \"Read the file config.toml\"\nAssistant: [TOOL_CALL]{\"name\":\"read_file\",\"arguments\":{\"path\":\"config.toml\"}}[/TOOL_CALL]\n\n"),
        (&["location"], "User: \"Where am I located?\"\nAssistant: [TOOL_CALL]{\"name\":\"location\",\"arguments\":{}}[/TOOL_CALL]\n\n"),
        (&["web_search"], "User: \"What's the weather like?\"\nAssistant: [TOOL_CALL]{\"name\":\"web_search\",\"arguments\":{\"query\":\"weather <city>\",\"render\":true}}[/TOOL_CALL]\n(Use render=true for factual queries like weather, prices, scores, or news so the actual page content is fetched and you can summarise it directly.)\n\n"),
        (&["skill"], "User: \"How do I feel?\" / \"What's my brain state?\"\nAssistant: [TOOL_CALL]{\"name\":\"skill\",\"arguments\":{\"command\":\"status\"}}[/TOOL_CALL]\n(Use the \"skill\" tool for ALL EEG/brain/device queries. Pass the command name inside \"arguments\", e.g. {\"command\":\"status\"}. Do NOT call \"status\" or any other command name directly as a tool — always wrap it with the \"skill\" tool.)\n\n"),
        (&["skill", "date"], "User: \"Check my brain state, then tell me the time.\"\nAssistant: [TOOL_CALL]{\"name\":\"skill\",\"arguments\":{\"command\":\"status\"}}[/TOOL_CALL]\n[TOOL_CALL]{\"name\":\"date\",\"arguments\":{}}[/TOOL_CALL]\n(One tool call for EACH part of the request, all in the same reply.)\n"),
    ];
    let offered = |n: &str| tools.iter().any(|t| t.function.name == n);
    let shown: String = EXAMPLES
        .iter()
        .filter(|(needs, _)| needs.iter().all(|n| offered(n)))
        .map(|(_, text)| *text)
        .collect();
    if !shown.is_empty() {
        return shown;
    }
    tools
        .first()
        .map(|t| {
            format!(
                "User: \"(a request that needs {0})\"\nAssistant: [TOOL_CALL]{1}[/TOOL_CALL]\n",
                t.function.name,
                example_call(t)
            )
        })
        .unwrap_or_default()
}

/// The compact block's one-line examples, filtered the same way.
fn compact_examples(tools: &[Tool]) -> String {
    const EXAMPLES: &[(&str, &str)] = &[
        ("date", "[TOOL_CALL]{\"name\":\"date\",\"arguments\":{}}[/TOOL_CALL]\n"),
        ("bash", "[TOOL_CALL]{\"name\":\"bash\",\"arguments\":{\"command\":\"ls ~/Desktop/\"}}[/TOOL_CALL]\n"),
        ("skill", "[TOOL_CALL]{\"name\":\"skill\",\"arguments\":{\"command\":\"status\"}}[/TOOL_CALL]\nFor the \"skill\" tool, pass the command name inside arguments. Do NOT call command names like \"status\" directly — always use {\"name\":\"skill\",\"arguments\":{\"command\":\"...\"}}.\n"),
    ];
    let shown: String = EXAMPLES
        .iter()
        .filter(|(name, _)| tools.iter().any(|t| t.function.name == *name))
        .map(|(_, text)| *text)
        .collect();
    if !shown.is_empty() {
        return shown;
    }
    tools
        .first()
        .map(|t| format!("[TOOL_CALL]{}[/TOOL_CALL]\n", example_call(t)))
        .unwrap_or_default()
}

/// `{"name":…,"arguments":{…}}` for `t`, with a placeholder for each required parameter.
fn example_call(t: &Tool) -> String {
    let mut args = serde_json::Map::new();
    if let Some(params) = &t.function.parameters {
        let required: Vec<&str> = params
            .get("required")
            .and_then(|r| r.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        for name in required {
            args.insert(name.to_string(), serde_json::Value::String(format!("<{name}>")));
        }
    }
    // By hand: a map sorts its keys, and every example puts "name" first.
    format!(
        r#"{{"name":{},"arguments":{}}}"#,
        Value::String(t.function.name.clone()),
        Value::Object(args)
    )
}
