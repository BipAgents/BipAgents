//! Native Rust built-in tools replacing Hermes' Python core tools:
//! `web_search`, `web_extract` (DNS + per-redirect SSRF guard + 2 MiB body cap), `terminal` (delegated to
//! `sandbox_exec.rs`), `execute_code` (sandboxed Python/JS), `process_manage`, `read_file`, `write_file`, `patch`,
//! `search_files` (no symlink traversal, read-only upload root enforcement, `spawn_blocking`), `memory` (flock +
//! prompt-injection scan), `session_search`, `todo_list` (emits redacted `todo.updated` [0026]), `skills_list`,
//! `skill_view`, `skill_manage` (strict name validation + prompt-injection scan), `clarify`, `vision_analyze`,
//! `image_generate`, `delegate_task`, and `browser_vault` (delegated to `browser_vault.rs`).
//!
//! ALL built-in tools pass through a single fail-closed policy gate (`is_toolset_allowed`) honoring:
//! 1. `agent.disabled_toolsets`,
//! 2. `agents_admin::DISK_TOOLS` denied for family, project, and non-isolated/non-sandboxed agents,
//! 3. `platform_toolsets.api_server` explicit allowlist (Claude Step 2 Review Finding #1).

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use regex::Regex;
use serde_json::{json, Map, Value};

use super::profile::{
    load_skills, scan_untrusted_memory_or_skill, update_memory_entries_locked, LoadedProfile,
};
use super::state_db::StateDb;
use super::tools::{ToolDef, ToolSource};

const MAX_FILE_READ_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB cap for read_file / vision_analyze
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024; // 1 MiB cap per file in search_files
const MAX_WEB_EXTRACT_BYTES: usize = 2 * 1024 * 1024; // 2 MiB cap per page in web_extract
const MAX_REDIRECTS: usize = 5;

/// Single fail-closed toolset gate reproducing Hermes' `platform_toolsets.api_server`, `disabled_toolsets`,
/// and BipAgents' `DISK_TOOLS` isolation policy for family, project, and non-isolated agents (Claude Finding #1).
pub fn is_toolset_allowed(profile: &LoadedProfile, toolset: &str) -> bool {
    if profile.disabled_toolsets.contains(toolset) {
        return false;
    }
    let is_disk_tool = crate::agents_admin::DISK_TOOLS.contains(&toolset);
    // Family and project agents NEVER expose disk/shell/browser toolsets (defense-in-depth).
    if profile.is_family_or_project && is_disk_tool {
        return false;
    }
    if let Some(explicit) = &profile.explicit_toolsets {
        return explicit.contains(toolset);
    }
    if profile.override_enabled_toolsets.contains(toolset) {
        return true;
    }
    // Keep 1.2 disk preferences. Actual availability also depends on the sandbox at turn time.
    let had_12_disk_tools = profile.coexist_hermes
        || profile.enabled_toolsets.iter().any(|t| t.starts_with("hermes-"));
    if had_12_disk_tools && matches!(toolset, "terminal" | "file" | "code_execution") {
        return true;
    }
    // Non-isolated, non-sandboxed fresh installs keep disk tools closed by default unless explicitly enabled.
    !(!profile.isolated && !profile.sandboxed && is_disk_tool)
}

/// Returns the core built-in tool definitions enabled for `profile` behind the single fail-closed gate.
pub fn builtin_tool_defs(profile: &LoadedProfile) -> Vec<ToolDef> {
    let mut tools = Vec::new();
    let allowed = |ts: &str| {
        is_toolset_allowed(profile, ts)
            && !(profile.coexist_without_sandbox() && matches!(ts, "terminal" | "code_execution"))
    };

    if allowed("web") {
        tools.push(ToolDef {
            name: "web_search".into(),
            description: "Search the public web for facts, pages or news. Its results are hours to months old: what a site sells or books on given dates is only true there, price and places left, in your browser if you have one.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query"},
                    "limit": {"type": "integer", "description": "Maximum results (default 5)"}
                },
                "required": ["query"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
        tools.push(ToolDef {
            name: "web_extract".into(),
            description: "Fetch and extract readable plain text from one or more public HTTP(S) URLs.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "urls": {"type": "array", "items": {"type": "string"}, "description": "URLs to read"},
                    "url": {"type": "string", "description": "Single URL to read"}
                }
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
    }

    if (allowed("terminal") || allowed("code_execution")) && profile.terminal.docker_volumes.iter()
        .any(|s| super::file_change::Volume::parse(s).is_ok_and(|v| !v.readonly)) {
        tools.push(ToolDef {
            name: "file_change".into(),
            description: "Change one file in a writable mounted folder. Use the mount path, e.g. /partage/report.txt. Create and append are free. Delete (file or empty folder) and replace need the person's OK only for protected files. For binary files supply a workspace source instead of content.".into(),
            input_schema: json!({
                "type":"object", "required":["action","path"], "additionalProperties":false,
                "properties":{
                    "action":{"type":"string","enum":["create","append","delete","replace"]},
                    "path":{"type":"string"}, "content":{"type":"string"}, "source":{"type":"string"}
                }
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("terminal") {
        tools.push(ToolDef {
            name: "terminal".into(),
            description: "Run a shell command in the agent's sandboxed workspace. Batch independent read-only checks in one command or send multiple calls in one response. Read files together via parallel read_file calls. Reuse recent results. Keep writes and approvals separate.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Shell command to execute"},
                    "timeout": {"type": "integer", "description": "Timeout in seconds (default 60)"}
                },
                "required": ["command"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
        tools.push(ToolDef {
            name: "process_manage".into(),
            description: "Inspect or stop running sandbox containers/processes for this agent.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "kill"]},
                    "target": {"type": "string", "description": "Container name (hermes-...) when action=kill"}
                },
                "required": ["action"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("code_execution") {
        tools.push(ToolDef {
            name: "execute_code".into(),
            description: "Execute a Python or JavaScript snippet inside the agent's sandboxed workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "code": {"type": "string", "description": "Source code to run"},
                    "language": {"type": "string", "enum": ["python", "javascript"], "description": "Language (default python)"},
                    "timeout": {"type": "integer", "description": "Timeout in seconds (default 60)"}
                },
                "required": ["code"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("file") {
        tools.push(ToolDef {
            name: "read_file".into(),
            description: "Read a text file with line numbers and pagination, or list a directory, in /workspace, /partage, /fichiers, /envoi, or /lecture. Use this instead of cat/head/tail/ls in terminal.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File to read, or directory to list (relative to /workspace, or /workspace/..., /partage/..., /fichiers/..., /envoi/..., /lecture/...)"},
                    "offset": {"type": "integer", "description": "Line number to start reading from (1-indexed, default 1)"},
                    "limit": {"type": "integer", "description": "Maximum number of lines to read (default 400)"}
                },
                "required": ["path"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
        tools.push(ToolDef {
            name: "write_file".into(),
            description: "Create or overwrite a text file in the agent's workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
        tools.push(ToolDef {
            name: "patch".into(),
            description: "Replace an exact substring inside a workspace file.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"}
                },
                "required": ["path", "old_string", "new_string"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
        tools.push(ToolDef {
            name: "search_files".into(),
            description: "Search for a text or regex pattern inside workspace files.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"}
                },
                "required": ["pattern"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
    }

    if allowed("memory") {
        tools.push(ToolDef {
            name: "memory".into(),
            description: "Save durable facts to persistent memory that survive across sessions. Memory is injected into every future turn, so keep entries compact and high-signal.\n\n\
HOW: make ALL your changes to one target in ONE call via an 'operations' array (each item: {action, content?, old_text?}). The batch applies atomically and the char limit is checked only on the FINAL result — so a single call can remove/patch stale entries to free room AND add new ones, even when an add alone would overflow. The response reports current/limit chars and confirms completion; one batch call finishes the update, so don't repeat it.\n\n\
WHEN: only for facts that apply to EVERY session regardless of task: who the user is, stable environment facts, standing conventions with no task home. Anything learned while doing a task (procedures, pitfalls, and the user's preferences and corrections for that kind of work) belongs in the task's skill via skill_manage, where it loads only when relevant; memory is injected into every turn and must stay small.\n\n\
IF FULL: an add is rejected with the current entries shown. Reissue as ONE batch that removes or shortens enough stale entries and adds the new one together.\n\n\
TARGETS: 'user' = who the user is (name, role, preferences, style). 'memory' = your notes (environment, conventions, tool quirks, lessons).\n\n\
SKIP: trivial/obvious info, easily re-discovered facts, raw data dumps, task progress, completed-work logs, temporary TODO state (use session_search for those). Reusable procedures belong in a skill, not memory.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "enum": ["memory", "user"],
                        "description": "Which memory store: 'memory' for personal notes, 'user' for user profile."
                    },
                    "operations": {
                        "type": "array",
                        "description": "Changes applied atomically in one call against the final char budget; a single change is a one-item list.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "action": {"type": "string", "enum": ["add", "patch", "remove"]},
                                "content": {"type": "string", "description": "Required for 'add' and 'patch'. For 'add', the new entry. For 'patch', the text that replaces old_text; the rest of the entry is kept."},
                                "old_text": {"type": "string", "description": "REQUIRED for 'patch' and 'remove': text from one entry. 'patch' replaces exactly this span (it must occur once in the entry); 'remove' deletes the whole entry. Omit for 'add'."}
                            },
                            "required": ["action"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["target", "operations"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("session_search") {
        tools.push(ToolDef {
            name: "session_search".into(),
            description: "Search your past messages with your person, including older ones of this conversation you no longer see. Every word must match: give one to three key words.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "limit": {"type": "integer"}
                },
                "required": ["query"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
    }

    if allowed("todo") {
        tools.push(ToolDef {
            name: "todo_list".into(),
            description: "Track multi-step task progress shown live to the user.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "content": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"]}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("skills") {
        tools.push(ToolDef {
            name: "skills_list".into(),
            description: "List available skill guides for this agent.".into(),
            input_schema: json!({"type": "object", "properties": {}}),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
        tools.push(ToolDef {
            name: "skill_view".into(),
            description: "Read a skill, its terminal directory and linked files. Pass file_path to read a supporting file.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {"name": {"type": "string"}, "file_path": {"type": "string"}},
                "required": ["name"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
        tools.push(ToolDef {
            name: "skill_manage".into(),
            description: "Create or edit SKILL.md with content. Use write_file with file_path and file_content, or patch with old_string and new_string (defaults to SKILL.md).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["create", "edit", "delete", "write_file", "patch"]},
                    "name": {"type": "string"},
                    "category": {"type": "string"},
                    "content": {"type": "string"},
                    "file_path": {"type": "string", "description": "Relative to the skill, under scripts/, references/, templates/ or assets/."},
                    "file_content": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                },
                "required": ["action", "name"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("clarify") {
        tools.push(ToolDef {
            name: "clarify".into(),
            description: "Ask the user one or more questions when you need a decision or feedback. Pass every question in `questions` (recommended option first; omit `choices` for free-text).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 5,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {"type": "string"},
                                "choices": {"type": "array", "items": {"type": "string"}},
                                "multi_select": {"type": "boolean"}
                            },
                            "required": ["question"]
                        }
                    },
                    "question": {"type": "string"},
                    "choices": {"type": "array", "items": {"type": "string"}}
                }
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
    }

    // Browser vault tool (patch 0007 + Claude Re-measurement #10): exact Hermes v0.23.6 schema gated behind `browser` toolset!
    if allowed("browser") && profile.vault_list_only {
        tools.push(ToolDef {
            name: "browser_vault".into(),
            description: "The accesses your person already keeps for you (action list): their sites and names, never a \
                          secret. Look here before asking for one; a browser task logs in with it."
                .into(),
            input_schema: json!({"type": "object", "properties": {"action": {"type": "string", "enum": ["list"]}},
                                 "required": ["action"]}),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
    } else if allowed("browser") && profile.browser_vault_only {
        tools.push(ToolDef {
            name: "browser_vault".into(),
            description: "What your person's vault holds for you, and the 2FA code of a saved login. Secrets never enter the conversation. Actions: list (their logins as handles, with when to use each); enter_code (after the password, on that login's own site: types the code made from its saved authenticator key; no_code_field: approve on their device). To log in, use `vault_login`. A code the site sent by SMS or e-mail: your person takes over your browser and types it on the page themselves. For payment cards, use `pay_with_card`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "enter_code"]
                    },
                    "handle": {
                        "type": "string",
                        "description": "enter_code: a handle from list."
                    },
                    "target": {
                        "type": "string",
                        "enum": ["browser", "preview"],
                        "description": "enter_code: 'preview' = the Desktop in-app browser page beside the chat, 'browser' = the managed automation browser."
                    }
                },
                "required": ["action"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("vision") && (profile.model.supports_vision || profile.vision_model.is_some()) {
        tools.push(ToolDef {
            name: "vision_analyze".into(),
            description: "Analyze an image URL or local image path and answer a question about it.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "image_url": {"type": "string"},
                    "question": {"type": "string"}
                },
                "required": ["image_url", "question"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        });
    }

    // Only expose `image_generate` when an image generation model is configured (0 wasted tokens otherwise!).
    if (allowed("image_gen") || allowed("image_generation")) && profile.image_endpoint.is_some() {
        tools.push(ToolDef {
            name: "image_generate".into(),
            description: "Generate an image from a text prompt using the configured image model.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": {"type": "string"},
                    "size": {"type": "string"}
                },
                "required": ["prompt"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    if allowed("delegation") {
        tools.push(ToolDef {
            name: "delegate_task".into(),
            description: "Delegate a self-contained sub-task to a focused child run and return its final summary.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "goal": {"type": "string", "description": "Clear goal for the sub-agent"},
                    "context": {"type": "string", "description": "Relevant background context"},
                    "max_turns": {"type": "integer", "description": "Optional step cap (default 12, max 30)"}
                },
                "required": ["goal"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        });
    }

    tools
}

async fn query_websurfx(http: &reqwest::Client, base: &str, query: &str, limit: usize) -> Result<String, String> {
    let url = format!("{}/search", base.trim_end_matches('/'));
    let resp = http
        .get(&url)
        .query(&[("q", query), ("json", "true")])
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| format!("Le moteur de recherche web local (websurfx) n'est pas joignable : {e}"))?;
    let status = resp.status();
    let body = read_capped_text(resp, MAX_WEB_EXTRACT_BYTES).await?;
    if !status.is_success() {
        return Err(format!(
            "Le moteur de recherche web local (websurfx) a répondu HTTP {status} : {}",
            body.chars().take(200).collect::<String>()
        ));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Réponse JSON invalide du moteur de recherche local (websurfx) : {e}"))?;
    let results: Vec<Value> = v
        .get("results")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(limit)
                .map(|r| {
                    let engines: Vec<&str> = r
                        .get("engine")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let raw_url = r.get("url").and_then(Value::as_str).unwrap_or("").trim();
                    let norm_url = if !raw_url.is_empty() && !raw_url.starts_with("http://") && !raw_url.starts_with("https://") {
                        format!("https://{raw_url}")
                    } else {
                        raw_url.to_string()
                    };
                    let snippet = strip_html(r.get("description").and_then(Value::as_str).unwrap_or(""));
                    json!({
                        "title": strip_html(r.get("title").and_then(Value::as_str).unwrap_or("")),
                        "url": norm_url,
                        "snippet": snippet,
                        "engines": engines,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if results.is_empty() {
        let errs: Vec<String> = v
            .get("engineErrorsInfo")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        let eng = e.get("engine").and_then(Value::as_str).unwrap_or("?");
                        let msg = e.get("error").and_then(Value::as_str).unwrap_or("");
                        (!msg.is_empty()).then(|| format!("{eng}: {msg}"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Ok(serde_json::to_string_pretty(&json!({
            "query": query,
            "results": [],
            "note": if errs.is_empty() {
                "Aucun résultat trouvé pour cette requête.".to_string()
            } else {
                format!("Aucun résultat trouvé (moteurs : {}).", errs.join("; "))
            }
        }))
        .unwrap_or_default());
    }
    Ok(serde_json::to_string_pretty(&json!({"query": query, "results": results})).unwrap_or_default())
}

async fn query_searxng(http: &reqwest::Client, base: &str, query: &str, limit: usize) -> Result<String, String> {
    let url = format!("{}/search", base.trim_end_matches('/'));
    let resp = http
        .get(&url)
        .query(&[("q", query), ("format", "json")])
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| format!("Le moteur de recherche web local (SearXNG) n'est pas joignable : {e}"))?;
    let status = resp.status();
    let body = read_capped_text(resp, MAX_WEB_EXTRACT_BYTES).await?;
    if !status.is_success() {
        return Err(format!(
            "Le moteur de recherche web local (SearXNG) a répondu HTTP {status} : {}",
            body.chars().take(200).collect::<String>()
        ));
    }
    let v: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Réponse JSON invalide du moteur de recherche local (SearXNG) : {e}"))?;
    let results: Vec<Value> = v
        .get("results")
        .and_then(Value::as_array)
        .map(|arr| {
            // Google's come as « http:///url?…&q=CAES… » (25/12), no address to open nor give: after the others, without it
            let link = |r: &Value| r["url"].as_str().filter(|url| !url.starts_with("http:///")).unwrap_or("").to_owned();
            let (linked, bare): (Vec<_>, Vec<_>) = arr.iter().partition(|r| !link(r).is_empty());
            linked.into_iter().chain(bare).take(limit)
                .map(|r| {
                    json!({
                        "title": r.get("title").and_then(Value::as_str).unwrap_or(""),
                        "url": link(r),
                        "snippet": r.get("content").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(serde_json::to_string_pretty(&json!({"query": query, "results": results})).unwrap_or_default())
}

pub async fn exec_web_search_with_config(
    http: &reqwest::Client,
    config: &crate::config::Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("web_search: missing `query`")?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5).clamp(1, 20) as usize;
    let mut configured_err: Option<String> = None;

    // 1. Tavily API
    if let Some(key) = profile.env.get("TAVILY_API_KEY").filter(|k| !k.is_empty()) {
        let resp = http
            .post("https://api.tavily.com/search")
            .timeout(Duration::from_secs(25))
            .json(&json!({"api_key": key, "query": query, "max_results": limit}))
            .send()
            .await
            .map_err(|e| format!("tavily search failed: {e}"))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
            return Ok(serde_json::to_string_pretty(&v).unwrap_or_default());
        }
        configured_err = Some(format!("tavily search HTTP {}", resp.status()));
    }

    // 2. Exa Search API
    if let Some(key) = profile.env.get("EXA_API_KEY").filter(|k| !k.is_empty()) {
        let resp = http
            .post("https://api.exa.ai/search")
            .header("x-api-key", key)
            .timeout(Duration::from_secs(25))
            .json(&json!({"query": query, "numResults": limit}))
            .send()
            .await
            .map_err(|e| format!("exa search failed: {e}"))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
            return Ok(serde_json::to_string_pretty(&v).unwrap_or_default());
        }
        configured_err = Some(format!("exa search HTTP {}", resp.status()));
    }

    // 3. Brave Search API (`BRAVE_API_KEY` or Hermes' `BRAVE_SEARCH_API_KEY`)
    if let Some(key) = profile
        .env
        .get("BRAVE_API_KEY")
        .or_else(|| profile.env.get("BRAVE_SEARCH_API_KEY"))
        .filter(|k| !k.is_empty())
    {
        let resp = http
            .get("https://api.search.brave.com/res/v1/web/search")
            .query(&[("q", query), ("count", &limit.to_string())])
            .header("X-Subscription-Token", key)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(25))
            .send()
            .await
            .map_err(|e| format!("brave search failed: {e}"))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
            let results: Vec<Value> = v
                .get("web")
                .and_then(|w| w.get("results"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(limit)
                        .map(|r| {
                            json!({
                                "title": r.get("title").and_then(Value::as_str).unwrap_or(""),
                                "url": r.get("url").and_then(Value::as_str).unwrap_or(""),
                                "snippet": r.get("description").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            return Ok(serde_json::to_string_pretty(&json!({"results": results})).unwrap_or_default());
        }
        configured_err = Some(format!("brave search HTTP {}", resp.status()));
    }

    // 4. Firecrawl Search API (keyed or self-hosted `FIRECRAWL_API_URL`, v2 first with v1 fallback)
    let fc_key = profile.env.get("FIRECRAWL_API_KEY").filter(|k| !k.is_empty());
    let fc_url_env = profile.env.get("FIRECRAWL_API_URL").filter(|u| !u.is_empty());
    if fc_key.is_some() || fc_url_env.is_some() {
        let base = fc_url_env
            .map(|u| u.trim_end_matches('/').to_string())
            .unwrap_or_else(|| "https://api.firecrawl.dev".to_string());
        for path in ["/v2/search", "/v1/search"] {
            let mut req = http
                .post(format!("{base}{path}"))
                .header("Content-Type", "application/json")
                .timeout(Duration::from_secs(30))
                .json(&json!({"query": query, "limit": limit}));
            if let Some(k) = fc_key {
                req = req.header("Authorization", format!("Bearer {k}"));
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
                    return Ok(serde_json::to_string_pretty(&v).unwrap_or_default());
                }
                Ok(resp) => configured_err = Some(format!("firecrawl search HTTP {}", resp.status())),
                Err(e) => configured_err = Some(format!("firecrawl search failed: {e}")),
            }
        }
    }

    // 5. Explicit SearXNG (`SEARXNG_URL` in profile `.env`)
    // During an upgrade the profile can still contain 1.2's generated URL
    // (including read-only or adopted profiles). Never query a neighbour's 8888.
    if let Some(base) = profile.env.get("SEARXNG_URL")
        .filter(|u| !u.is_empty() && !crate::no_nous::legacy_shared_search(config, u)) {
        return query_searxng(http, base, query, limit).await;
    }

    // 6. Explicit websurfx (`WEBSURFX_URL` in profile `.env`)
    if let Some(base) = profile.env.get("WEBSURFX_URL").filter(|u| !u.is_empty()) {
        return query_websurfx(http, base, query, limit).await;
    }

    if let Some(err) = configured_err {
        return Err(err);
    }

    // 7. Local per-server search engine (`[search]` in bridge.toml: websurfx by default, or searxng; NEVER keyless external APIs!).
    if profile
        .env
        .get("WEB_SEARCH_BACKEND")
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "off" | "none" | "disabled"))
        || config.search.backend == "off"
    {
        return Err("La recherche web est désactivée sur cette place.".into());
    }
    let local_url = std::env::var("BIPAGENTS_SEARCH_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| config.search.url.clone());
    if local_url.trim().is_empty() || crate::no_nous::legacy_shared_search(config, &local_url) {
        return Err("Aucun moteur de recherche web local n'est configuré.".into());
    }
    match config.search.backend.as_str() {
        "websurfx" => query_websurfx(http, &local_url, query, limit).await,
        _ => query_searxng(http, &local_url, query, limit).await,
    }
}

/// Returns true if `ip` is loopback, private, link-local, CGNAT/Tailscale (100.64.0.0/10), cloud metadata,
/// unspecified, documentation, or multicast.
pub fn is_private_or_local_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_documentation()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // 100.64.0.0/10 CGNAT / Tailscale
                || o[0] == 0
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // Benchmarking 198.18.0.0/15
                || o[0] >= 240 // Reserved
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_or_local_ip(std::net::IpAddr::V4(mapped));
            }
            // Only native global unicast. This also excludes IPv4-compatible addresses, NAT64,
            // link/site-local, ULA and multicast. Do not follow 6to4 or Teredo tunnels.
            let [first, second, ..] = v6.segments();
            first & 0xe000 != 0x2000
                || first == 0x2002
                || (first == 0x2001 && matches!(second, 0 | 0x0db8))
                || (first == 0x3fff && second < 0x1000) // documentation, 3fff::/20
        }
    }
}

/// Literal addresses bypass the HTTP resolver, so check them here on every hop.
fn public_url(raw_url: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw_url).map_err(|e| format!("invalid url `{raw_url}`: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http(s) URLs are allowed".into());
    }
    let host = parsed.host_str().ok_or("URL missing host")?.trim_matches(['[', ']']);
    let low = host.trim_end_matches('.').to_ascii_lowercase();
    if low == "localhost"
        || low.ends_with(".localhost")
        || low.ends_with(".local")
        || low.ends_with(".internal")
        || low.ends_with(".ts.net")
        || low == "metadata.google.internal"
    {
        return Err("local/private network URLs are blocked".into());
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_private_or_local_ip(ip) {
            return Err("local/private IP addresses are blocked".into());
        }
    }
    Ok(parsed)
}

#[derive(Debug, thiserror::Error)]
enum PublicDnsError {
    #[error("DNS resolution failed: {0}")]
    Lookup(#[from] std::io::Error),
    #[error("DNS resolution returned no addresses")]
    Empty,
    #[error("URL resolved to a local/private network address and was blocked")]
    Blocked,
}

fn checked_addresses(addrs: Vec<std::net::SocketAddr>) -> Result<reqwest::dns::Addrs, PublicDnsError> {
    if addrs.is_empty() {
        return Err(PublicDnsError::Empty);
    }
    if addrs.iter().any(|addr| is_private_or_local_ip(addr.ip())) {
        return Err(PublicDnsError::Blocked);
    }
    Ok(Box::new(addrs.into_iter()))
}

async fn public_addresses(host: &str) -> Result<reqwest::dns::Addrs, PublicDnsError> {
    let addrs = tokio::net::lookup_host((host, 0)).await?;
    checked_addresses(addrs.collect())
}

/// The connector consumes exactly the addresses checked here. Reqwest supplies the URL's port.
struct PublicDns;

impl reqwest::dns::Resolve for PublicDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move { public_addresses(name.as_str()).await.map_err(Into::into) })
    }
}

/// For URLs passed on without fetching them here (vision).
pub async fn validate_public_url(raw_url: &str) -> Result<url::Url, String> {
    let parsed = public_url(raw_url)?;
    if let Some(url::Host::Domain(host)) = parsed.host() {
        drop(public_addresses(host).await.map_err(|e| e.to_string())?);
    }
    Ok(parsed)
}

async fn read_capped_text(resp: reqwest::Response, max_bytes: usize) -> Result<String, String> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!("response body too large ({len} bytes > {max_bytes} limit)"));
        }
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("body read failed: {e}"))?;
        let remaining = max_bytes.saturating_sub(out.len());
        if bytes.len() > remaining {
            out.extend_from_slice(&bytes[..remaining]);
            break;
        }
        out.extend_from_slice(&bytes);
        if out.len() >= max_bytes {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Check every redirect, including literal IPs. A proxy could resolve the host independently.
pub async fn fetch_public_url_safe(raw_url: &str) -> Result<(u16, String, String), String> {
    fetch_with_dns(raw_url, std::sync::Arc::new(PublicDns)).await
}

async fn fetch_with_dns(
    raw_url: &str,
    resolver: std::sync::Arc<impl reqwest::dns::Resolve + 'static>,
) -> Result<(u16, String, String), String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(resolver)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("http client init failed: {e}"))?;

    let mut current = public_url(raw_url)?;
    for _hop in 0..=MAX_REDIRECTS {
        let resp = client
            .get(current.as_str())
            .header("User-Agent", "Mozilla/5.0 (compatible; BipAgents/1.2)")
            .send()
            .await
            .map_err(|e| {
                // Reqwest wraps resolver failures. Only surface our own policy decision.
                let error = anyhow::Error::new(e);
                if error.chain().any(|cause| matches!(cause.downcast_ref(), Some(PublicDnsError::Blocked))) {
                    PublicDnsError::Blocked.to_string()
                } else {
                    error.to_string()
                }
            })?;

        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("redirect without Location header")?;
            let next_url = current.join(loc).map_err(|e| format!("invalid redirect `{loc}`: {e}"))?;
            current = public_url(next_url.as_str())?;
            continue;
        }

        let code = status.as_u16();
        let body = read_capped_text(resp, MAX_WEB_EXTRACT_BYTES).await?;
        return Ok((code, current.to_string(), body));
    }
    Err(format!("too many redirects (max {MAX_REDIRECTS})"))
}

pub async fn exec_web_extract(_http: &reqwest::Client, args: &Map<String, Value>) -> Result<String, String> {
    let mut urls: Vec<String> = args
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(u) = args.get("url").and_then(Value::as_str) {
        urls.push(u.to_string());
    }
    if urls.is_empty() {
        return Err("web_extract: missing `url` or `urls`".into());
    }
    let pages = extract_pages(urls, |url| async move { fetch_public_url_safe(&url).await }).await;
    Ok(serde_json::to_string_pretty(&json!({"pages": pages})).unwrap_or_default())
}

pub(super) async fn extract_pages<F>(urls: Vec<String>, fetch: impl Fn(String) -> F) -> Vec<Value>
where
    F: std::future::Future<Output = Result<(u16, String, String), String>>,
{
    let fetch = &fetch;
    let pages = urls.into_iter().take(3).map(|raw_url| async move {
        match fetch(raw_url.clone()).await {
            Ok((status, final_url, body)) => {
                let clean = strip_html(&body);
                let clipped: String = clean.chars().take(16_000).collect();
                json!({"url": final_url, "status": status, "text": clipped})
            }
            Err(why) => json!({"url": raw_url, "error": why}),
        }
    });
    futures::future::join_all(pages).await
}

fn strip_html(html: &str) -> String {
    let no_script = Regex::new(r"(?is)<(script|style|noscript)[^>]*>.*?</(script|style|noscript)>").unwrap();
    let s = no_script.replace_all(html, " ");
    let tags = Regex::new(r"(?is)<[^>]+>").unwrap();
    let s = tags.replace_all(&s, " ");
    let s = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let ws = Regex::new(r"\s+").unwrap();
    ws.replace_all(s.trim(), " ").into_owned()
}

/// Executes Python or JavaScript code strictly inside `sandbox_exec` (never directly on host).
pub async fn exec_code(
    config: &crate::config::Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
    approve_risky: Option<super::sandbox_exec::ApprovalCallback>,
) -> Result<String, String> {
    let code = args.get("code").and_then(Value::as_str).ok_or("execute_code: missing `code`")?;
    let lang = args.get("language").and_then(Value::as_str).unwrap_or("python").to_ascii_lowercase();
    let timeout = args.get("timeout").and_then(Value::as_u64).unwrap_or(60).clamp(1, 300);

    let runner = match lang.as_str() {
        "python" | "py" | "python3" => "python3 -",
        "javascript" | "js" | "node" => "node -",
        other => return Err(format!("execute_code: unsupported language `{other}`")),
    };
    // stdin carries exactly the approved source. No mutable temporary script
    // and no interpolating code into the command line.
    let mut term_args = Map::new();
    term_args.insert("command".into(), json!(runner));
    term_args.insert("timeout".into(), json!(timeout));
    super::sandbox_exec::exec_local_or_sandboxed(config, profile, &term_args, Some(code), approve_risky).await
}

/// Lists or stops ONLY this agent's own `hermes-<8hex>` sandbox container (Low finding: never touches another agent's container!).
pub async fn exec_process_manage(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    super::sandbox_exec::prepare_coexist_sandbox(profile).await;
    if profile.coexist_without_sandbox() {
        return Err("process_manage: no sandbox available".into());
    }
    let action = args.get("action").and_then(Value::as_str).ok_or("process_manage: missing `action`")?;
    let bin = &profile.terminal.docker_binary;
    let own_cname = super::sandbox_exec::persistent_container_name(profile);
    match action {
        "list" => {
            let filter = format!("name=^{own_cname}$");
            let out = tokio::time::timeout(
                Duration::from_secs(10),
                tokio::process::Command::new(bin)
                    .args(["ps", "--filter", &filter, "--format", "{{.Names}}\t{{.Status}}"])
                    .output(),
            )
            .await
            .map_err(|_| "process_manage list timed out".to_string())?
            .map_err(|e| format!("process_manage unavailable: {e}"))?;
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            Ok(if txt.is_empty() { "No running sandbox processes.".into() } else { txt })
        }
        "kill" => {
            let target = args
                .get("target")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or(&own_cname);
            if target != own_cname {
                return Err(format!(
                    "process_manage kill: agent `{}` may only stop its own sandbox container `{own_cname}`",
                    profile.agent_name
                ));
            }
            super::sandbox_exec::remove_container(profile, None).await
                .map_err(|e| format!("process_manage kill failed: {e}"))?;
            Ok(format!("Stopped sandbox container `{own_cname}`."))
        }
        other => Err(format!("process_manage: unknown action `{other}`")),
    }
}

/// Converts a user-supplied path (`relative` OR absolute inside `root` OR `/workspace/...`) into a clean plain
/// relative `PathBuf` strictly inside `root` (no `..`, no leading `/`). Used with `crate::beneath::Dir` so ALL
/// opens/writes happen via `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` / `openat(O_NOFOLLOW)` — 100% immune
/// to TOCTOU symlink swaps (Claude Step 3 Blocker #6, Probes P3 & P4)!
fn relative_within_root(root: &Path, raw: &str, accept_workspace_alias: bool) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel_candidate = if accept_workspace_alias && (trimmed == "/workspace" || trimmed.starts_with("/workspace/")) {
        PathBuf::from(trimmed.trim_start_matches("/workspace").trim_start_matches('/'))
    } else if Path::new(trimmed).is_absolute() {
        let p = Path::new(trimmed);
        if let Ok(stripped) = p.strip_prefix(root) {
            stripped.to_path_buf()
        } else if let Ok(canon_root) = std::fs::canonicalize(root) {
            p.strip_prefix(&canon_root).ok()?.to_path_buf()
        } else {
            return None;
        }
    } else {
        PathBuf::from(trimmed)
    };
    let mut clean = PathBuf::new();
    for comp in rel_candidate.components() {
        match comp {
            std::path::Component::Normal(n) => clean.push(n),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(clean)
}

pub(super) fn workspace_relative(profile: &LoadedProfile, raw: &str) -> Option<PathBuf> {
    if profile.outbox_alias() {
        if let Some(rel) = raw.trim().strip_prefix("/envoi/") {
            return relative_within_root(&profile.terminal.cwd, rel, false);
        }
    }
    relative_within_root(&profile.terminal.cwd, raw, true)
}

/// Where `raw` is: in the folder mounted there (the most specific one, what the agent's programs see), else in its
/// workspace. The open folder and the name inside it. To write: the workspace and the agent's own folders only.
pub(super) fn placed(profile: &LoadedProfile, raw: &str, write: bool) -> Result<(crate::beneath::Dir, PathBuf), String> {
    let refused = || format!("path `{raw}` escapes the {}agent workspace", if write { "writable " } else { "" });
    let inside = workspace_relative(profile, raw);
    let path = inside.as_ref().map_or_else(|| raw.trim().into(), |rel| Path::new("/workspace").join(rel));
    let (dir, rel) = if let Some(v) = super::file_change::Volume::at(profile, &path) {
        // The bridge's own named volumes are only read in the container.
        if profile.coexist_without_sandbox() || !(v.own() || (!write && v.source.starts_with('/'))) {
            return Err(refused());
        }
        let outputs = crate::authored_files::Outputs::new(&profile.data_dir, &profile.agent_name);
        let dir = v.folder(&profile.agent_name, &outputs)
            .and_then(|folder| super::work_folder::follow(profile, &folder).map_err(|e| format!("mount root invalid: {e}")))?;
        (dir, path.strip_prefix(v.target).map_err(|e| e.to_string())?.to_owned())
    } else {
        let rel = inside.ok_or_else(refused)?;
        (profile.workspace().map_err(|e| format!("workspace root invalid: {e}"))?, rel)
    };
    if write && rel.as_os_str().is_empty() {
        return Err(refused());
    }
    Ok((dir, rel))
}

/// Opens a regular file strictly beneath its place (`placed`) or `profile.read_only_paths` via `crate::beneath::Dir`
/// (zero TOCTOU symlink race!).
fn open_readable_file_beneath(profile: &LoadedProfile, raw: &str) -> Result<std::fs::File, String> {
    let place = placed(profile, raw, false);
    if let Ok((dir, rel)) = &place {
        if !rel.as_os_str().is_empty() {
            return dir.open_file(rel).map_err(|e| format!("read_file refused/failed for `{raw}`: {e}"));
        }
    }
    if profile.coexist_without_sandbox() {
        return Err(format!("path `{raw}` escapes the agent workspace"));
    }
    for ro in &profile.read_only_paths {
        if ro.exists() {
            if let Some(rel) = relative_within_root(ro, raw, false) {
                if !rel.as_os_str().is_empty() {
                    let dir = crate::beneath::Dir::open(ro)
                        .map_err(|e| format!("read-only root invalid: {e}"))?;
                    return dir.open_file(&rel).map_err(|e| format!("read_file refused/failed for `{raw}`: {e}"));
                }
            }
        }
    }
    Err(format!("path `{raw}` escapes the agent workspace"))
}

fn is_container_volume_path(raw: &str) -> bool {
    crate::sandbox::MANAGED.iter().any(|dir| Path::new(raw.trim()).starts_with(dir))
}

pub(crate) fn container_read_file_python_cmd(raw: &str, offset_1: usize, limit: usize) -> Result<String, String> {
    let offset_1 = offset_1.max(1);
    let skip = offset_1 - 1;
    let end = skip.saturating_add(limit.clamp(1, 2000));
    let q = shlex::try_quote(raw).map_err(|e| e.to_string())?;
    Ok(format!(
        "python3 -c 'import sys, pathlib; p = pathlib.Path(sys.argv[1]); \
         (print(\"\\n\".join(sorted((x.name + (\"/\" if x.is_dir() else \"\")) for x in p.iterdir()))) if p.is_dir() \
         else print(\"\\n\".join(f\"{{i}}|{{l}}\" for i, l in enumerate(p.read_text(encoding=\"utf-8\", errors=\"replace\").splitlines()[{skip}:{end}], {offset_1}))))' {q}"
    ))
}

pub async fn exec_read_file_with_config(
    config: &crate::config::Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("read_file: missing `path`")?;
    // Hermes `offset` is 1-indexed (default 1); treat 0 and 1 identically as start-of-file.
    let offset_1 = args.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(400).clamp(1, 2000) as usize;

    // Claude Step 3 re-measurement #6 & Step 3c #1: Podman named volumes (`/partage`, `/fichiers`, `/envoi`, `/lecture`) live
    // inside the agent's sandbox container — read them INSIDE the container (never on the host)!
    if is_container_volume_path(raw)
        && matches!(
            super::sandbox_exec::resolve_sandbox_mode(config, profile).await,
            Ok(super::sandbox_exec::SandboxMode::Podman)
        )
        && open_readable_file_beneath(profile, raw).is_err()
    {
        let py_cmd = container_read_file_python_cmd(raw, offset_1, limit)?;
        let mut targs = Map::new();
        targs.insert("command".into(), json!(py_cmd));
        targs.insert("timeout".into(), json!(15));
        let res = super::sandbox_exec::exec_sandboxed_terminal(config, profile, &targs, None).await?;
        return Ok(res.strip_prefix("exit_code: 0\n").unwrap_or(&res).to_string());
    }
    exec_read_file(profile, args).await
}

pub async fn exec_read_file(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("read_file: missing `path`")?.to_string();
    let offset_1 = args.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
    let skip = offset_1 - 1;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(400).clamp(1, 2000) as usize;
    let prof = profile.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        // Support listing a workspace directory cleanly when `path` is a folder (matching Hermes `read_file`).
        if let Ok((root, rel)) = placed(&prof, &raw, false) {
            if let Ok(entries) = root.sub(&rel).and_then(|d| d.entries()) {
                let names: Vec<String> = entries
                    .into_iter()
                    .map(|(name, st)| {
                        let n = name.to_string_lossy().to_string();
                        if st.kind == crate::beneath::Kind::Dir { format!("{n}/") } else { n }
                    })
                    .collect();
                return Ok(names.join("\n"));
            }
        }
        let file = open_readable_file_beneath(&prof, &raw)?;
        let meta = file.metadata().map_err(|e| format!("read_file failed: {e}"))?;
        if meta.len() > MAX_FILE_READ_BYTES {
            return Err(format!("read_file: file exceeds 2 MiB safety cap ({} bytes)", meta.len()));
        }
        let mut buf = Vec::new();
        file.take(MAX_FILE_READ_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("read_file failed: {e}"))?;
        if buf.len() as u64 > MAX_FILE_READ_BYTES {
            return Err("read_file: file exceeds 2 MiB safety cap".into());
        }
        let text = String::from_utf8(buf).map_err(|_| "read_file: file is not valid UTF-8 text".to_string())?;
        let lines: Vec<String> = text
            .lines()
            .enumerate()
            .skip(skip)
            .take(limit)
            .map(|(idx, l)| format!("{}|{l}", idx + 1))
            .collect();
        Ok(lines.join("\n"))
    })
    .await
    .map_err(|e| format!("read_file join failed: {e}"))?
}

pub async fn exec_write_file(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("write_file: missing `path`")?.to_string();
    let content = args.get("content").and_then(Value::as_str).ok_or("write_file: missing `content`")?.to_string();
    if content.len() as u64 > MAX_FILE_READ_BYTES {
        return Err("write_file: content exceeds 2 MiB limit".into());
    }
    let prof = profile.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let (root, rel) = placed(&prof, &raw, true)?;
        let parent_dir = match rel.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(p) => root.make_dirs(p, Some(0o755)).map_err(|e| format!("write_file mkdir failed: {e}"))?,
            None => root,
        };
        let fname = rel.file_name().ok_or("write_file: missing file name")?;
        // Refuse overwriting a symlink even atomically if a symlink was swapped in (check + atomic temp-rename).
        if parent_dir.stat(fname).is_ok_and(|st| st.kind == crate::beneath::Kind::Link) {
            return Err(format!("write_file refused: `{raw}` is a symbolic link"));
        }
        // `beneath::Dir::write_file` creates a private temp file via `O_CREAT|O_EXCL|O_NOFOLLOW` and `renameat`s it
        // inside the open folder fd — NEVER follows symlinks to overwrite any host file (closes Probe P4!).
        parent_dir
            .write_file(fname, 0o644, None, |f| f.write_all(content.as_bytes()))
            .map_err(|e| format!("write_file failed: {e}"))?;
        Ok(format!("Wrote {} bytes to {raw}", content.len()))
    })
    .await
    .map_err(|e| format!("write_file join failed: {e}"))?
}

pub async fn exec_patch_file(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("patch: missing `path`")?.to_string();
    let old_s = args.get("old_string").and_then(Value::as_str).ok_or("patch: missing `old_string`")?.to_string();
    let new_s = args.get("new_string").and_then(Value::as_str).ok_or("patch: missing `new_string`")?.to_string();
    let prof = profile.clone();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let (root, rel) = placed(&prof, &raw, true)?;
        let file = root.open_file(&rel).map_err(|e| format!("patch read failed: {e}"))?;
        let meta = file.metadata().map_err(|e| format!("patch stat failed: {e}"))?;
        if meta.len() > MAX_FILE_READ_BYTES {
            return Err("patch: file exceeds 2 MiB limit".into());
        }
        let mut buf = Vec::new();
        file.take(MAX_FILE_READ_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("patch read failed: {e}"))?;
        let text = String::from_utf8(buf).map_err(|_| "patch: file is not UTF-8".to_string())?;
        if !text.contains(&old_s) {
            return Err("patch: `old_string` not found in file".into());
        }
        let updated = text.replacen(&old_s, &new_s, 1);
        let (parent_dir, fname) = root.parent_of(&rel).map_err(|e| format!("patch parent failed: {e}"))?;
        parent_dir
            .write_file(&fname, 0o644, None, |f| f.write_all(updated.as_bytes()))
            .map_err(|e| format!("patch write failed: {e}"))?;
        Ok(format!("Patched {raw}"))
    })
    .await
    .map_err(|e| format!("patch join failed: {e}"))?
}

pub async fn exec_search_files(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let pattern = args.get("pattern").and_then(Value::as_str).ok_or("search_files: missing `pattern`")?.to_string();
    let re = Regex::new(&pattern).map_err(|e| format!("invalid regex: {e}"))?;
    let sub = args.get("path").and_then(Value::as_str).unwrap_or(".").to_string();
    let prof = profile.clone();
    tokio::task::spawn_blocking(move || {
        let place = placed(&prof, &sub, false);
        let start_dir = if let Ok((root, rel)) = &place {
            root.sub(rel).map_err(|e| format!("search_files path error: {e}"))?
        } else if prof.coexist_without_sandbox() {
            return Err(format!("path `{sub}` escapes the agent workspace"));
        } else {
            let mut found = None;
            for ro in &prof.read_only_paths {
                if ro.exists() {
                    if let Some(rel) = relative_within_root(ro, &sub, false) {
                        let root = crate::beneath::Dir::open(ro)
                            .map_err(|e| format!("read-only root invalid: {e}"))?;
                        found = Some(root.sub(&rel).map_err(|e| format!("search_files path error: {e}"))?);
                        break;
                    }
                }
            }
            found.ok_or_else(|| format!("path `{sub}` escapes the agent workspace"))?
        };
        let mut hits = Vec::new();
        // The folders mounted below, by their name from there: searched in place of what they hide.
        let start = Path::new("/workspace").join(workspace_relative(&prof, &sub).unwrap_or_else(|| sub.trim().into()));
        let mounts: Vec<_> = prof.terminal.docker_volumes.iter().filter_map(|spec| {
            let target = super::file_change::Volume::parse(spec).ok()?.target;
            Some((target.strip_prefix(&start).ok()?.to_owned(), placed(&prof, target.to_str()?, false).ok()?.0))
        }).collect();
        walk_search_beneath(&start_dir, "", &mounts, &re, &mut hits, 0);
        if hits.is_empty() {
            Ok("No matches found.".into())
        } else {
            Ok(hits.join("\n"))
        }
    })
    .await
    .map_err(|e| format!("search_files join failed: {e}"))?
}

fn walk_search_beneath(dir: &crate::beneath::Dir, prefix: &str, mounts: &[(PathBuf, crate::beneath::Dir)], re: &Regex,
                       hits: &mut Vec<String>, depth: usize) {
    use std::io::Read;
    if hits.len() >= 100 || depth > 24 {
        return;
    }
    let Ok((entries, _)) = dir.entries_at_most(1000) else { return };
    for (name, st) in entries {
        // NEVER follow symlinks (`Kind::Link` skipped, `sub_one`/`open_file` use `O_NOFOLLOW`!).
        let rel = if prefix.is_empty() {
            name.to_string_lossy().into_owned()
        } else {
            format!("{prefix}/{}", name.to_string_lossy())
        };
        match st.kind {
            crate::beneath::Kind::Dir => {
                if let Some((_, mount)) = mounts.iter().find(|(at, _)| at == Path::new(&rel)) {
                    walk_search_beneath(mount, &rel, mounts, re, hits, depth + 1);
                } else if let Ok(sub) = dir.sub_one(&name) {
                    walk_search_beneath(&sub, &rel, mounts, re, hits, depth + 1);
                }
            }
            crate::beneath::Kind::File if st.size <= MAX_SEARCH_FILE_BYTES => {
                if let Ok(file) = dir.open_file(Path::new(&name)) {
                    let mut buf = Vec::new();
                    if file.take(MAX_SEARCH_FILE_BYTES).read_to_end(&mut buf).is_ok() {
                        if let Ok(text) = String::from_utf8(buf) {
                            for (idx, line) in text.lines().enumerate() {
                                if re.is_match(line) {
                                    hits.push(format!("{rel}:{}: {}", idx + 1, line.chars().take(160).collect::<String>()));
                                    if hits.len() >= 100 {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn exec_memory(profile: &LoadedProfile, args: &Map<String, Value>, guest_turn: bool) -> Result<String, String> {
    if guest_turn {
        return Err("Memory modification is disabled during guest turns.".into());
    }
    let target = args.get("target").and_then(Value::as_str).unwrap_or("memory");
    let (file, limit) = match target {
        "user" => {
            if !profile.user_profile_enabled {
                return Err("USER.md profile is disabled for this agent.".into());
            }
            ("USER.md", profile.user_char_limit)
        }
        _ => ("MEMORY.md", profile.memory_char_limit),
    };

    // Build atomic list of operations: Hermes v0.23.6 `operations: [...]` array OR legacy single `{action, ...}`.
    let ops: Vec<Map<String, Value>> = if let Some(arr) = args.get("operations").and_then(Value::as_array) {
        if arr.is_empty() {
            return Err("memory: `operations` must be a non-empty array".into());
        }
        arr.iter().filter_map(|v| v.as_object().cloned()).collect()
    } else if args.get("action").and_then(Value::as_str).is_some() {
        vec![args.clone()]
    } else {
        return Err("memory: missing `operations` (or `action`)".into());
    };

    let only_removes = ops.iter().all(|op| op.get("action").and_then(Value::as_str) == Some("remove"));

    // Hold exclusive `flock` across the ENTIRE read-modify-write cycle (Claude Step 3 #16)!
    let written_by_us = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let written_clone = written_by_us.clone();
    let (entries, applied) = update_memory_entries_locked(&profile.profile_dir, file, limit, move |entries| {
        let mut applied = 0usize;
        for op in &ops {
            let action = op.get("action").and_then(Value::as_str).ok_or("memory op: missing `action`")?;
            match action {
                "add" => {
                    let content = op
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or("memory add: missing `content`")?;
                    scan_untrusted_memory_or_skill(content)?;
                    if !entries.iter().any(|e| e == content) {
                        entries.push(content.to_string());
                    }
                    written_clone.lock().unwrap_or_else(|e| e.into_inner()).push(content.to_string());
                    applied += 1;
                }
                "patch" => {
                    let old = op.get("old_text").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("memory patch: missing `old_text`")?;
                    let content = op
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or("memory patch: missing `content`")?;
                    scan_untrusted_memory_or_skill(content)?;
                    let matches: Vec<usize> = entries
                        .iter()
                        .enumerate()
                        .filter_map(|(i, e)| e.contains(old).then_some(i))
                        .collect();
                    if matches.is_empty() {
                        return Err(format!("memory patch: `old_text` not found in {file}"));
                    }
                    if matches.len() > 1 {
                        return Err("memory patch: `old_text` matches multiple entries; provide a more specific span".into());
                    }
                    let idx = matches[0];
                    if entries[idx].matches(old).count() != 1 {
                        return Err("memory patch: `old_text` must occur once in the target entry".into());
                    }
                    entries[idx] = entries[idx].replacen(old, content, 1);
                    written_clone.lock().unwrap_or_else(|e| e.into_inner()).push(entries[idx].clone());
                    applied += 1;
                }
                "replace" => {
                    let old = op.get("old_text").and_then(Value::as_str).ok_or("memory replace: missing `old_text`")?;
                    let content = op
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or("memory replace: missing `content`")?;
                    scan_untrusted_memory_or_skill(content)?;
                    let pos = entries.iter().position(|e| e.contains(old)).ok_or("memory replace: entry not found")?;
                    entries[pos] = content.to_string();
                    written_clone.lock().unwrap_or_else(|e| e.into_inner()).push(content.to_string());
                    applied += 1;
                }
                "remove" => {
                    let old = op
                        .get("old_text")
                        .or_else(|| op.get("content"))
                        .and_then(Value::as_str)
                        .ok_or("memory remove: missing `old_text`")?;
                    let before = entries.len();
                    entries.retain(|e| !e.contains(old));
                    if entries.len() == before {
                        return Err(format!(
                            "memory remove: entry not found in {file}, nothing removed. Don't say it is gone: the \
other target or their notebook may hold it."
                        ));
                    }
                    applied += 1;
                }
                other => return Err(format!("memory: unknown action `{other}`")),
            }
        }
        Ok(applied)
    })?;
    let authored_now = written_by_us.lock().unwrap_or_else(|e| e.into_inner()).clone();
    super::profile::record_bipagents_authored_memory(&profile.data_dir, &profile.agent_name, &authored_now);
    let used_chars: usize = entries.join("\n§\n").chars().count();
    // a removal alone is often « oublie ça »: what it did not touch is said (not when room is made for something new)
    let left = if only_removes { " Removed here only: their notebook may still hold it." } else { "" };
    Ok(format!(
        "Updated {file} ({applied} op(s) applied, {} entries, {used_chars}/{limit} chars).{left}",
        entries.len()
    ))
}

pub fn exec_session_search(db: &StateDb, current_session: &str, args: &Map<String, Value>) -> Result<String, String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("session_search: missing `query`")?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10).clamp(1, 20) as usize;
    let (hits, partial) = db.search_messages(query, Some(current_session), limit).map_err(|e| e.to_string())?;
    let mut found = json!({"results": hits.iter().map(|hit| hit.for_agent()).collect::<Vec<_>>()});
    if partial {
        found["note"] = json!("The oldest messages were not reached in time.");
    }
    Ok(found.to_string())
}

pub fn exec_skills_list(profile: &LoadedProfile) -> String {
    let skills = load_skills(profile);
    let arr: Vec<Value> = skills
        .into_iter()
        .map(|s| json!({"name": s.name, "category": s.category, "optional": s.optional, "description": s.description}))
        .collect();
    serde_json::to_string_pretty(&json!({"skills": arr})).unwrap_or_default()
}

pub async fn exec_skill_view(
    config: &crate::config::Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    // A guide remains readable without a shell. Never expose a host skill path in that case.
    let mode = super::sandbox_exec::available_sandbox_mode(config, profile).await?;
    super::skill_files::view(profile, args, mode)
}

/// Strict skill name check: prevents `.` / `..` / path traversal from wiping `skills/` (Claude Finding #8b).
pub fn is_valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

pub fn exec_skill_manage(profile: &LoadedProfile, args: &Map<String, Value>, guest_turn: bool) -> Result<String, String> {
    super::skill_files::manage(profile, args, guest_turn)
}

pub async fn exec_vision_analyze_with_config(
    http: &reqwest::Client,
    config: &crate::config::Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<(String, super::llm::CallUsage), String> {
    let raw_image = args.get("image_url").and_then(Value::as_str).ok_or("vision_analyze: missing `image_url`")?;
    let question = args.get("question").and_then(Value::as_str).unwrap_or("Describe this image accurately.");

    let mime_for = |p: &str| {
        let low = p.to_ascii_lowercase();
        if low.ends_with(".png") {
            "image/png"
        } else if low.ends_with(".webp") {
            "image/webp"
        } else if low.ends_with(".gif") {
            "image/gif"
        } else {
            "image/jpeg"
        }
    };

    // Security: validate public URL (SSRF guard) or confine local file paths to workspace / sandbox volumes!
    let image_url = if raw_image.starts_with("data:") {
        raw_image.to_string()
    } else if raw_image.starts_with("http://") || raw_image.starts_with("https://") {
        validate_public_url(raw_image).await?;
        raw_image.to_string()
    } else if let Ok(file) = open_readable_file_beneath(profile, raw_image) {
        use std::io::Read;
        let meta = file.metadata().map_err(|e| format!("vision_analyze failed: {e}"))?;
        if meta.len() > MAX_FILE_READ_BYTES * 5 {
            return Err("vision_analyze: image exceeds 10 MiB limit".into());
        }
        let mut bytes = Vec::new();
        file.take(MAX_FILE_READ_BYTES * 5 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("vision_analyze read failed: {e}"))?;
        use base64::Engine;
        format!("data:{};base64,{}", mime_for(raw_image), base64::engine::general_purpose::STANDARD.encode(&bytes))
    } else if is_container_volume_path(raw_image)
        && matches!(
            super::sandbox_exec::resolve_sandbox_mode(config, profile).await,
            Ok(super::sandbox_exec::SandboxMode::Podman)
        )
    {
        // Podman named volumes (`/envoi/...`, `/partage/...`) live inside the sandbox container — read & base64 inside it!
        let q = shlex::try_quote(raw_image).map_err(|e| e.to_string())?;
        let py_cmd = format!(
            "python3 -c 'import sys, base64, pathlib; p = pathlib.Path(sys.argv[1]); b = p.read_bytes(); \
             assert len(b) <= 10*1024*1024, \"too large\"; print(base64.b64encode(b).decode(\"ascii\"))' {q}"
        );
        let mut targs = Map::new();
        targs.insert("command".into(), json!(py_cmd));
        targs.insert("timeout".into(), json!(15));
        let res = super::sandbox_exec::exec_sandboxed_terminal(config, profile, &targs, None).await?;
        let b64 = res.strip_prefix("exit_code: 0\n").unwrap_or(&res).trim().to_string();
        if b64.is_empty() || b64.starts_with("exit_code:") {
            return Err(format!("vision_analyze: unable to read container image `{raw_image}`: {b64}"));
        }
        format!("data:{};base64,{b64}", mime_for(raw_image))
    } else {
        return Err(format!("vision_analyze: path `{raw_image}` escapes the agent workspace"));
    };

    let ep = profile.vision_model.as_ref().unwrap_or(&profile.model);
    let msgs = vec![json!({
        "role": "user",
        "content": [
            {"type": "text", "text": question},
            {"type": "image_url", "image_url": {"url": image_url}}
        ]
    })];
    // Use `llm::chat_once` with GLM `low` reasoning floor + full `provider` routing + exact `CallUsage` accounting!
    let opts = super::llm::CallOptions {
        no_retry: false,
        reasoning: None,
        stream: false,
        disable_thinking_for_recovery: true,
        drop_tools: true,
        extra_user_hint: None,
        dump_sessions_dir: None,
        dump_session_id: None,
        stream_interrupt: None,
    };
    let empty_set = std::collections::HashSet::new();
    let resp = super::llm::chat_once(http, ep, &msgs, &[], &opts, &empty_set, |_| {}).await?;
    Ok((resp.content, resp.usage))
}

#[allow(dead_code)]
pub async fn exec_vision_analyze(
    http: &reqwest::Client,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let cfg = crate::config::Config::with_key("");
    let (txt, _) = exec_vision_analyze_with_config(http, &cfg, profile, args).await?;
    Ok(txt)
}

pub async fn exec_image_generate(
    http: &reqwest::Client,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let ep = profile.image_endpoint.as_ref().ok_or("image_generate: no image generation model configured")?;
    let prompt = args.get("prompt").and_then(Value::as_str).ok_or("image_generate: missing `prompt`")?;
    let size = args.get("size").and_then(Value::as_str).unwrap_or("1024x1024");
    let url = format!("{}/images/generations", ep.base_url.trim_end_matches('/'));
    let resp = http
        .post(&url)
        .header("Authorization", format!("Bearer {}", ep.api_key))
        .timeout(Duration::from_secs(90))
        .json(&json!({"model": ep.model, "prompt": prompt, "size": size, "n": 1}))
        .send()
        .await
        .map_err(|e| format!("image_generate failed: {e}"))?;
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(serde_json::to_string_pretty(&val).unwrap_or_default())
}

#[cfg(test)]
mod web_dns_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct FakeDns(std::net::SocketAddr, AtomicUsize);

    impl reqwest::dns::Resolve for FakeDns {
        fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            let addr = self.0;
            let first = self.1.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                // Only the first answer stands in for a public server. A new lookup must fail.
                if first && name.as_str() == "page.test" {
                    Ok(Box::new(std::iter::once(addr)) as reqwest::dns::Addrs)
                } else {
                    checked_addresses(vec!["1.1.1.1:0".parse().unwrap(), addr]).map_err(Into::into)
                }
            })
        }
    }

    #[tokio::test]
    async fn one_lookup_for_the_page_and_a_checked_destination_on_redirect() {
        use axum::{response::Redirect, routing::get, Router};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/", get(|| async { "Public page" }))
            .route("/name", get(|| async { Redirect::temporary("http://other.test/") }))
            .route("/ip", get(|| async { Redirect::temporary("http://[::1]/") }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (path, calls) in [("", 1), ("name", 2), ("ip", 1)] {
            let dns = Arc::new(FakeDns(addr, AtomicUsize::new(0)));
            let url = format!("http://page.test/{path}");
            let result = fetch_with_dns(&url, dns.clone()).await;
            if path.is_empty() {
                assert_eq!(result.unwrap(), (200, url, "Public page".into()));
            } else if path == "name" {
                assert_eq!(result.unwrap_err(), PublicDnsError::Blocked.to_string());
            } else {
                assert!(result.unwrap_err().contains("local/private IP addresses are blocked"));
            }
            assert_eq!(dns.1.load(Ordering::SeqCst), calls);
        }
        server.abort();
    }
}
