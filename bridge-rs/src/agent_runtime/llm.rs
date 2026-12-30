//! OpenAI-compatible streaming LLM client with full GLM-5.3 Flash, DeepSeek V4.1 Flash, and local
//! thinking-model resilience (patches 0010, 0011, 0020, 0025, 0027).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use futures::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::profile::{ModelEndpoint, ModelWait};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallUsage {
    /// The whole prompt, including cache reads and writes, as sent in run usage events.
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub reasoning_tokens: i64,
}

impl CallUsage {
    /// Hermes stores three disjoint input buckets. Session readers add them back together.
    pub fn uncached_input(&self) -> i64 {
        self.input_tokens.saturating_sub(self.cache_read_tokens).saturating_sub(self.cache_write_tokens).max(0)
    }

    pub fn total_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }

    pub fn add(&mut self, other: &CallUsage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamInterrupt {
    None,
    Cancelled,
    UserSteer,
}

#[derive(Clone)]
pub struct StreamInterruptHandle {
    pub wake: std::sync::Arc<tokio::sync::Notify>,
    pub check: std::sync::Arc<dyn Fn() -> StreamInterrupt + Send + Sync>,
}

impl std::fmt::Debug for StreamInterruptHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StreamInterruptHandle(..)")
    }
}

mod retry;
use retry::Reply;
pub(super) use retry::credit_refused;
pub(crate) use retry::{model_unavailable, routine_model_unavailable};

async fn next_chunk_or_interrupt<S>(
    stream: &mut S,
    interrupt: Option<&StreamInterruptHandle>,
    allow_steer_cut: bool,
) -> Result<Option<Result<bytes::Bytes, retry::Failure>>, StreamInterrupt>
where
    S: futures::Stream<Item = Result<bytes::Bytes, retry::Failure>> + Unpin,
{
    let Some(h) = interrupt else {
        return Ok(stream.next().await);
    };
    loop {
        let notified = h.wake.notified();
        match (h.check)() {
            StreamInterrupt::Cancelled => return Err(StreamInterrupt::Cancelled),
            StreamInterrupt::UserSteer if allow_steer_cut => return Err(StreamInterrupt::UserSteer),
            _ => {}
        }
        tokio::pin!(notified);
        tokio::select! {
            biased;
            _ = &mut notified => {
                continue;
            }
            chunk = stream.next() => return Ok(chunk),
        }
    }
}

#[derive(Default)]
struct ModelStream {
    lines: super::sse::Lines,
    eof: bool,
    done: bool,
    /// The provider said the reply ended (`finish_reason`, `response.completed`, `message_stop`).
    finished: bool,
    malformed: bool,
    /// The stream ended in the middle of an event, before any text.
    cut: bool,
    cancelled: bool,
    steered: bool,
}

impl ModelStream {
    async fn read(
        &mut self,
        stream: &mut futures::stream::BoxStream<'static, Result<bytes::Bytes, retry::Failure>>,
        opts: &CallOptions,
        keep_text: bool,
        error: &str,
    ) -> Result<bool, retry::Failure> {
        if self.eof {
            return Ok(false);
        }
        match next_chunk_or_interrupt(stream, opts.stream_interrupt.as_ref(), keep_text).await {
            Ok(Some(Ok(bytes))) => self.lines.push(&bytes),
            // A broken connection (reset or idle timeout) is a failed turn, even after some text:
            // a cut reply must not be saved as complete nor a routine's report delivered half-written (review
            // 19/12 flux-utf8-131 B1). Once the provider said the reply ended (`[DONE]`, a finish reason), a
            // missing HTTP trailer changes nothing.
            Ok(Some(Err(e))) if !(keep_text && (self.done || self.finished)) => {
                return Err(e.with_context(error));
            }
            // Some servers close without the final newline. Keep complete text events, never replay a response
            // already being shown.
            Ok(None | Some(Err(_))) => {
                self.eof = true;
                if self.lines.is_blank() {
                    return Ok(false);
                }
                self.lines.push(b"\n");
            }
            Err(reason) => {
                self.cancelled = reason == StreamInterrupt::Cancelled;
                self.steered = reason == StreamInterrupt::UserSteer;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn next_event(&mut self, keep_text: bool) -> Result<Option<Value>, String> {
        while let Some(data) = self.lines.next_data()? {
            if self.done || data.is_empty() {
                self.malformed = true;
                continue;
            }
            if data == "[DONE]" {
                self.done = true;
                continue;
            }
            match serde_json::from_str::<Value>(data) {
                Ok(value) => {
                    let ended = value["choices"].as_array().is_some_and(|c| c.iter().any(|c| !c["finish_reason"].is_null()))
                        || matches!(value["type"].as_str(), Some("response.completed" | "message_stop"));
                    self.finished |= ended;
                    return Ok(Some(value));
                }
                // A cut inside the first tool event is not an empty reply.
                Err(_) if self.eof && !keep_text => self.cut = true,
                Err(_) => self.malformed = true,
            }
        }
        Ok(None)
    }

    /// Whether the batch arrived cut: none of its calls may run (`LlmResponse::incomplete`).
    fn cut_tools<K>(&self, calls: &mut BTreeMap<K, (String, String, String)>, complete: bool) -> bool {
        if self.cancelled || self.steered {
            calls.clear();
        }
        self.cut || (!calls.is_empty() && (!complete || self.malformed))
    }
}

/// The provider's safety filter, in OpenAI's word, GLM's or Claude's.
fn refused(finish_reason: Option<&str>) -> bool {
    matches!(finish_reason, Some("content_filter" | "sensitive" | "refusal"))
}

#[derive(Debug, Clone, Default)]
pub struct LlmResponse {
    // Verified on the wire, before default arguments/IDs, markup recovery or text stripping.
    pub(super) native_silence: bool,
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: CallUsage,
    pub content_filtered: bool,
    pub call_markup_only: bool,
    /// The stream ended before its tool calls did.
    cut_calls: bool,
    pub interrupted_by_steer: bool,
    pub interrupted_by_cancel: bool,
    // A cancelled in-flight call keeps its usage event. A pause between attempts has no call to record.
    pub(super) interrupted_during_backoff: bool,
}

impl LlmResponse {
    /// A call cut or malformed, in any provider's shape: it must never become a no-argument call, nor let the
    /// others of the same interrupted batch run on their own.
    fn incomplete(&self) -> bool {
        self.cut_calls || !self.tool_calls.is_empty()
            && (matches!(self.finish_reason.as_deref(), Some("length" | "max_tokens" | "incomplete"))
                || self.tool_calls.iter().any(|call| {
                    call.name.trim().is_empty() || !(call.arguments.trim().is_empty()
                        || serde_json::from_str::<Value>(&call.arguments).is_ok_and(|v| v.is_object()))
                }))
    }

    /// Words that stop before their end: the length limit, a full context.
    pub(super) fn cut_short(&self) -> bool {
        self.tool_calls.is_empty() && !self.content.trim().is_empty() && matches!(self.finish_reason.as_deref(),
            Some("length" | "max_tokens" | "incomplete" | "model_context_window_exceeded" | "network_error"))
    }

    /// Something to show or to do, or a reason to stop here.
    fn answers(&self) -> bool {
        self.interrupted_by_cancel || self.interrupted_by_steer || self.content_filtered
            || !self.content.trim().is_empty() || !self.tool_calls.is_empty()
    }
}

#[derive(Debug, Clone, Default)]
pub struct CallOptions {
    pub no_retry: bool,
    pub reasoning: Option<Value>,
    pub stream: bool,
    pub disable_thinking_for_recovery: bool,
    pub drop_tools: bool,
    pub extra_user_hint: Option<String>,
    pub dump_sessions_dir: Option<std::path::PathBuf>,
    pub dump_session_id: Option<String>,
    pub stream_interrupt: Option<StreamInterruptHandle>,
}

/// True when the model's bare name starts with `glm` (patch 0011: GLM returns empty on reasoning disabled).
pub fn is_glm_model(model: &str) -> bool {
    let bare = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    bare.starts_with("glm")
}

/// Mistral 5 (Nano, Flash), with or without a provider prefix. It takes only two levels, `low` and `high`: `none`,
/// `medium` and `xhigh` are HTTP 400 at EUrouter (measured 22/12), and a change of level or of tool list makes the next
/// call pay its whole prompt again, since both come before the conversation in its cache.
pub fn is_mistral5(model: &str) -> bool {
    let bare = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    bare.starts_with("mistral-5")
}

/// The level a Mistral model takes for the one asked, each refusing the others' (their documentation, 22/12; Mistral 5
/// measured): never one that costs more than asked. None: a model of theirs without levels.
pub(crate) fn mistral_effort(model: &str, asked: Option<&str>) -> Option<&'static str> {
    let bare = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    let is = |names: &[&str]| names.iter().any(|name| bare.starts_with(name));
    let high = matches!(asked, Some("high" | "xhigh" | "max"));
    if is(&["mistral-5"]) {
        Some(if high { "high" } else { "low" })
    } else if is(&["mistral-large-4"]) {
        Some(if high { "high" } else if asked == Some("medium") { "medium" } else { "low" })
    } else if is(&["mistral-small-2603", "mistral-small-4", "mistral-medium-3-5"]) {
        Some(if high { "high" } else { "none" })
    } else {
        None
    }
}

/// Mistral answers with a list of chunks, the thinking then the words, where the others answer with a string.
/// (the words, the thinking); None for a plain string or nothing.
pub(crate) fn chunks(content: &Value) -> Option<(String, String)> {
    fn text(value: &Value, out: &mut String) {
        match value {
            Value::String(s) => out.push_str(s),
            Value::Array(list) => list.iter().for_each(|item| text(item, out)),
            Value::Object(_) => text(&value["text"], out),
            _ => {}
        }
    }
    let list = content.as_array()?;
    let (mut words, mut thinking) = (String::new(), String::new());
    for chunk in list {
        match chunk["type"].as_str() {
            Some("thinking") => text(&chunk["thinking"], &mut thinking),
            Some("text") => text(&chunk["text"], &mut words),
            _ => {}
        }
    }
    Some((words, thinking))
}

/// A message or a streamed delta in the usual shape: its chunk list as `content` and `reasoning_content` strings.
pub(crate) fn plain_content(message: &mut Value) {
    if let Some((words, thinking)) = chunks(&message["content"]) {
        message["content"] = json!(words);
        if !thinking.is_empty() {
            message["reasoning_content"] = json!(thinking);
        }
    }
}

/// What Mistral's own server takes: the call ids of a conversation begun on another model in its format (nine letters
/// or digits), the same id giving the same one each time so the prompt's cached start doesn't move.
fn mistral_call_ids(messages: &mut [Value]) {
    fn fit(id: &mut Value) {
        use sha2::{Digest, Sha256};
        if let Some(given) = id.as_str().filter(|s| s.len() != 9 || !s.bytes().all(|b| b.is_ascii_alphanumeric())) {
            *id = json!(hex::encode(Sha256::digest(given))[..9]);
        }
    }
    for message in messages {
        if let Some(id) = message.get_mut("tool_call_id") {
            fit(id);
        }
        for call in message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(id) = call.get_mut("id") {
                fit(id);
            }
        }
    }
}

/// Flash's direct API names and versioned router slugs, including provider prefixes.
pub fn is_deepseek_flash(model: &str) -> bool {
    let name = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    matches!(name.split(':').next().unwrap_or_default(),
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4.1-flash" | "deepseek-v4.1-flash-1214")
}

// OpenRouter uses the plaintext alias. Some proxies also emit a null canonical field.
fn reasoning_text(message: &Value) -> Option<&str> {
    message["reasoning_content"].as_str().filter(|s| !s.is_empty())
        .or_else(|| message["reasoning"].as_str())
}

/// OpenRouter takes a `reasoning` object; every other chat endpoint takes the flat `reasoning_effort`.
fn openrouter(endpoint: &ModelEndpoint) -> bool {
    endpoint.provider.eq_ignore_ascii_case("openrouter")
        || url::Url::parse(&endpoint.base_url).is_ok_and(|url| url.host_str() == Some("openrouter.ai"))
}

fn flash_thinking(endpoint: &ModelEndpoint, opts: &CallOptions, body: &mut Map<String, Value>) {
    let requested = opts.reasoning.as_ref();
    let effort = requested.and_then(|r| r["effort"].as_str())
        .or(endpoint.default_reasoning_effort.as_deref()).unwrap_or("low");
    let disabled = opts.disable_thinking_for_recovery || effort == "none"
        || requested.is_some_and(|r| r["enabled"] == false);
    if openrouter(endpoint) {
        body.insert("reasoning".into(), if disabled { json!({"enabled": false}) } else { json!({"effort": effort}) });
    } else if disabled && !crate::model_route::pins(&endpoint.base_url)
        && !crate::outside_model::own_address(&endpoint.base_url) {
        body.insert("thinking".into(), json!({"type": "disabled"}));
    } else {
        // DeepSeek maps medium and xhigh to high. Send only native effort names.
        let level = match effort {
            _ if disabled => "none",
            "minimal" | "low" => "low",
            "max" | "ultra" => "max",
            _ => "high",
        };
        body.insert("reasoning_effort".into(), json!(level));
    }
}

/// True when leaked tool-call markup recovery is allowed (patch 0010: custom/local servers or DeepSeek models).
pub fn allows_leaked_tool_recovery(endpoint: &ModelEndpoint) -> bool {
    endpoint.provider.eq_ignore_ascii_case("custom")
        || endpoint.model.to_ascii_lowercase().contains("deepseek")
}

static THINK_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<think>.*?</think>").expect("valid regex"));
static TOOL_CALL_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<tool_call>\s*(\{.*?\})\s*</tool_call>").expect("valid regex"));

// Servers emit both ASCII and full-width bars, sometimes with spaces between tokens.
fn dsml(pattern: &str) -> Regex {
    Regex::new(&pattern.replace("DSML", r"\s*[|｜]\s*DSML\s*[|｜]\s*")).expect("valid regex")
}

static DSML_WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
    dsml(r"(?is)^<DSML((?:function_)?calls)\b[^>]*>(.*)<\s*/DSML((?:function_)?calls)\s*>$")
});
static DSML_INVOKE: LazyLock<Regex> = LazyLock::new(|| {
    dsml(r"(?is)^<DSMLinvoke\b([^<>]*?)(?:/>|>(.*?)<\s*/DSMLinvoke\s*>)")
});
static DSML_PARAM: LazyLock<Regex> = LazyLock::new(|| {
    dsml(r"(?is)^<DSMLparameter\b([^<>]*)>(.*?)<\s*/DSMLparameter\s*>")
});
static DSML_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s+([\w:.-]+)\s*=\s*"([^"]*)""#).expect("valid regex")
});

fn dsml_attributes(mut attrs: &str) -> Option<(&str, bool)> {
    let mut name = None;
    let mut string = false;
    while !attrs.trim().is_empty() {
        let attr = DSML_ATTR.captures(attrs)?;
        match &attr[1] {
            "name" if name.is_some() => return None,
            "name" => name = Some(attr.get(2)?.as_str().trim()),
            "string" => string = attr[2].eq_ignore_ascii_case("true"),
            _ => {}
        }
        attrs = &attrs[attr[0].len()..];
    }
    Some((name.filter(|s| !s.is_empty())?, string))
}

/// Consume the entire block, including each invoke's body. A broken parameter or prose
/// must never turn into a call with missing arguments.
fn dsml_calls(mut text: &str, allowed: &HashSet<String>) -> Option<Vec<ToolCall>> {
    if let Some(wrapper) = DSML_WRAPPER.captures(text) {
        if !wrapper[1].eq_ignore_ascii_case(&wrapper[3]) {
            return None;
        }
        text = wrapper.get(2)?.as_str().trim();
    }
    let mut calls = Vec::new();
    while !text.is_empty() {
        let invoke = DSML_INVOKE.captures(text)?;
        let (mut name, _) = dsml_attributes(&invoke[1])?;
        let mut body = invoke.get(2).map_or("", |m| m.as_str().trim());
        let mut args = Map::new();
        while !body.is_empty() {
            let param = DSML_PARAM.captures(body)?;
            let (key, string) = dsml_attributes(&param[1])?;
            let value = &param[2];
            let parsed = if string {
                Value::String(value.to_owned())
            } else {
                serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.trim().to_owned()))
            };
            if args.insert(key.to_owned(), parsed).is_some() {
                return None;
            }
            body = body[param[0].len()..].trim_start();
        }
        // The observed browser call lost one underscore. Only accept this exact spelling
        // for the registered read operation, never infer an arbitrary MCP name.
        if name == "mcp__stealth_list_instances" && !allowed.contains(name) {
            name = "mcp__stealth__list_instances";
        }
        if allowed.contains(name) {
            calls.push(ToolCall {
                id: format!("call_rec_{}", uuid::Uuid::new_v4().simple()),
                name: name.to_owned(),
                arguments: Value::Object(args).to_string(),
            });
        }
        text = text[invoke[0].len()..].trim_start();
    }
    Some(calls)
}

static DEEPSEEK_CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<[|｜]tool[▁_]call[▁_]begin[|｜]>\s*(?:function<[|｜]tool[▁_]sep[|｜]>)?([A-Za-z0-9_.:-]+)\s*(?:<[|｜]tool[▁_]sep[|｜]>)?\s*(?:```(?:json)?)?\s*(\{.*?\})\s*(?:```)?\s*<[|｜]tool[▁_]call[▁_]end[|｜]>")
        .expect("valid regex")
});
/// What DeepSeek V3 and V3.1 write around their calls.
static DEEPSEEK_CALLS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<[|｜]tool[▁_]calls[▁_](?:begin|end)[|｜]>").expect("valid regex"));
static ANY_MARKUP_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)</?(?:tool_call|arg_key|arg_value|function_call|[|｜]DSML|[|｜]tool)").expect("valid regex"));

/// Attempts strict markup-only recovery of leaked tool calls (patch 0010 security invariant: ONLY when non-`<think>`
/// content is 100% markup with zero prose, and ONLY for tools registered in `allowed_tools`).
pub fn recover_leaked_tool_calls(
    raw: &str,
    endpoint: &ModelEndpoint,
    allowed_tools: &HashSet<String>,
) -> (Vec<ToolCall>, bool) {
    let without_think = THINK_BLOCK.replace_all(raw, "");
    let trimmed = without_think.trim();
    if trimmed.is_empty() {
        return (Vec::new(), false);
    }

    let mut recovered = Vec::new();

    if allows_leaked_tool_recovery(endpoint) {
        // DSML, with or without a calls/function_calls envelope.
        if let Some(calls) = dsml_calls(trimmed, allowed_tools) {
            let retry = calls.is_empty();
            return (calls, retry);
        }

        // <tool_call>{"name": "...", "arguments": {...}}</tool_call>
        for cap in TOOL_CALL_TAG.captures_iter(trimmed) {
            if let Ok(v) = serde_json::from_str::<Value>(&cap[1]) {
                if let Some(name) = v.get("name").and_then(Value::as_str) {
                    if allowed_tools.contains(name) {
                        let args = v
                            .get("arguments")
                            .map(|a| if a.is_string() { a.as_str().unwrap().to_string() } else { a.to_string() })
                            .unwrap_or_else(|| "{}".into());
                        recovered.push(ToolCall {
                            id: format!("call_rec_{}", uuid::Uuid::new_v4().simple()),
                            name: name.to_string(),
                            arguments: args,
                        });
                    }
                }
            }
        }
        let remainder = TOOL_CALL_TAG.replace_all(trimmed, "");

        // DeepSeek V3 native <|tool_call_begin|>, V3.1's without « function » nor a code block
        for cap in DEEPSEEK_CALL.captures_iter(trimmed) {
            let name = cap[1].trim();
            if allowed_tools.contains(name) {
                recovered.push(ToolCall {
                    id: format!("call_rec_{}", uuid::Uuid::new_v4().simple()),
                    name: name.to_string(),
                    arguments: cap[2].trim().to_string(),
                });
            }
        }
        let remainder = DEEPSEEK_CALL.replace_all(&remainder, "");
        let remainder = DEEPSEEK_CALLS.replace_all(&remainder, "");

        // Security audit invariant (patch 0010): if ANY non-markup prose remains alongside recovered calls, reject!
        if !recovered.is_empty() && !remainder.trim().is_empty() {
            recovered.clear();
        }
    }

    // Check if the reply was raw non-reasoning tool markup with zero visible text (e.g., GLM `<arg_key>`).
    let stripped_tags = Regex::new(r"(?is)<[^>]+>").unwrap().replace_all(trimmed, "");
    let call_markup_only = recovered.is_empty()
        && allows_leaked_tool_recovery(endpoint)
        && (crate::no_reply::only_call_markup(trimmed)
            || (ANY_MARKUP_TAG.is_match(trimmed) && stripped_tags.trim().is_empty()));

    (recovered, call_markup_only)
}

/// Strips `<think>...</think>` blocks if a local server emitted them inline inside `content`.
pub fn strip_inline_think(text: &str) -> (String, String) {
    let mut thoughts = Vec::new();
    for m in THINK_BLOCK.find_iter(text) {
        let inner = m
            .as_str()
            .trim_start_matches("<think>")
            .trim_start_matches("<THINK>")
            .trim_end_matches("</think>")
            .trim_end_matches("</THINK>")
            .trim();
        if !inner.is_empty() {
            thoughts.push(inner.to_string());
        }
    }
    let clean = THINK_BLOCK.replace_all(text, "").trim().to_string();
    (clean, thoughts.join("\n"))
}

// Match Hermes normalize_usage. Some proxies send several aliases for the same counter.
fn first_count(u: &Value, paths: &[&str]) -> i64 {
    paths.iter().filter_map(|path| u.pointer(path)?.as_i64()).find(|&n| n > 0).unwrap_or(0)
}

fn extract_usage(val: &Value) -> CallUsage {
    let Some(u) = val.get("usage") else { return CallUsage::default() };
    CallUsage {
        input_tokens: first_count(u, &["/prompt_tokens", "/input_tokens"]),
        output_tokens: first_count(u, &["/completion_tokens", "/output_tokens"]),
        cache_read_tokens: first_count(u, &[
            "/prompt_tokens_details/cached_tokens", "/cache_read_input_tokens", "/prompt_cache_hit_tokens", "/cached_tokens",
        ]),
        cache_write_tokens: first_count(u, &[
            "/prompt_tokens_details/cache_write_tokens", "/prompt_tokens_details/cache_creation_input_tokens",
            "/cache_creation_input_tokens", "/cache_write_tokens",
        ]),
        reasoning_tokens: first_count(u, &["/completion_tokens_details/reasoning_tokens"]),
    }
}

fn responses_usage(u: &Value) -> CallUsage {
    CallUsage {
        input_tokens: first_count(u, &["/input_tokens"]),
        output_tokens: first_count(u, &["/output_tokens"]),
        cache_read_tokens: first_count(u, &["/input_tokens_details/cached_tokens"]),
        cache_write_tokens: first_count(u, &["/input_tokens_details/cache_write_tokens", "/input_tokens_details/cache_creation_tokens"]),
        reasoning_tokens: first_count(u, &["/output_tokens_details/reasoning_tokens"]),
    }
}

fn anthropic_usage(u: &Value) -> CallUsage {
    // Native Messages gives the fresh input directly. Chat and Responses already include the cache.
    let read = first_count(u, &["/cache_read_input_tokens"]);
    let written = first_count(u, &["/cache_creation_input_tokens"]);
    CallUsage {
        input_tokens: first_count(u, &["/input_tokens"]).saturating_add(read).saturating_add(written),
        output_tokens: first_count(u, &["/output_tokens"]),
        cache_read_tokens: read,
        cache_write_tokens: written,
        reasoning_tokens: first_count(u, &["/output_tokens_details/thinking_tokens"]),
    }
}

pub fn build_payload(
    endpoint: &ModelEndpoint,
    messages: &[Value],
    tools: &[Value],
    opts: &CallOptions,
) -> Value {
    let mut msgs = messages.to_vec();
    let flash = is_deepseek_flash(&endpoint.model);
    // Keep replay private to Flash chat requests carrying tools. Other providers may
    // reject the extra field, and a recovery request can deliberately omit tools.
    if !flash || opts.drop_tools || tools.is_empty() {
        for message in &mut msgs {
            if let Some(obj) = message.as_object_mut() {
                obj.remove("reasoning_content");
            }
        }
    }
    if let Some(hint) = &opts.extra_user_hint {
        msgs.push(json!({"role": "user", "content": hint}));
    }

    let direct_mistral = crate::model_route::mistral_api(&endpoint.base_url);
    if direct_mistral {
        mistral_call_ids(&mut msgs);
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(endpoint.model));
    body.insert("messages".into(), Value::Array(msgs));
    body.insert("stream".into(), json!(opts.stream));
    // Mistral's own API counts the tokens of a stream without being asked, and refuses fields it doesn't know.
    if opts.stream && !direct_mistral {
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }

    if !opts.drop_tools && !tools.is_empty() {
        body.insert("tools".into(), Value::Array(tools.to_vec()));
        body.insert("tool_choice".into(), json!("auto"));
    }

    // Reasoning / thinking controls (patches 0010 & 0011):
    // A provider's GLM returns empty when reasoning is disabled -> enforce `low` floor, its default too (-74% cost, 3x
    // faster). Not at home: the name may hide another model, that thinks at `low` (Alex's DeepSeek, 25/12).
    // The flat field, as Hermes' custom provider sends it: a home server skips a `reasoning` object without a word, so
    // no level ever reached it (TensorFold, 25/12).
    let glm = is_glm_model(&endpoint.model) && !crate::outside_model::own_address(&endpoint.base_url);
    let on_eurouter = crate::model_route::pins(&endpoint.base_url);
    if flash {
        flash_thinking(endpoint, opts, &mut body);
    } else if direct_mistral || (is_mistral5(&endpoint.model) && crate::model_route::routes_effort(&endpoint.base_url)) {
        let asked = match &opts.reasoning {
            _ if opts.disable_thinking_for_recovery => None,
            Some(r) => r["effort"].as_str().filter(|_| r["enabled"] != false),
            None => endpoint.default_reasoning_effort.as_deref(),
        };
        if let Some(effort) = mistral_effort(&endpoint.model, asked) {
            body.insert("reasoning_effort".into(), json!(effort));
        }
    } else {
        let asked = match &opts.reasoning {
            _ if opts.disable_thinking_for_recovery => Some("none"),
            Some(r) if r["enabled"] == false => Some("none"),
            Some(r) => Some(r["effort"].as_str().unwrap_or("none")),
            None => endpoint.default_reasoning_effort.as_deref(),
        };
        let off = asked.is_some_and(|effort| effort.eq_ignore_ascii_case("none"));
        let asked = if glm && (off || asked.is_none()) { Some("low") } else { asked };
        if let Some(effort) = asked {
            if openrouter(endpoint) {
                body.insert("reasoning".into(), if off && !glm { json!({"enabled": false}) } else { json!({"effort": effort}) });
            } else {
                body.insert("reasoning_effort".into(), json!(effort));
            }
        }
        if opts.disable_thinking_for_recovery && !glm && endpoint.provider.eq_ignore_ascii_case("custom") {
            body.insert("chat_template_kwargs".into(), json!({"enable_thinking": false, "thinking": false}));
        }
    }

    // Claude Re-measurement #1 (CRITIQUE): merge `providers.<name>.extra_body` (including EUrouter `provider`
    // pinning + privacy controls `data_collection: deny`, `max_retention_days: 0`) verbatim into the request body!
    for (k, v) in &endpoint.extra_body {
        body.insert(k.clone(), v.clone());
    }
    if crate::model_route::routes_effort(&endpoint.base_url) {
        crate::model_route::remove_thinking_switches(&mut body);
    }
    if on_eurouter {
        let mut val = Value::Object(body);
        // Ensure `provider` object with `data_collection: deny`, `max_retention_days: 0` is ALWAYS present on EUrouter!
        if !val.get("provider").is_some_and(Value::is_object) {
            crate::model_route::add_to_body(&endpoint.provider_order, &endpoint.base_url, &mut val);
        } else if let Some(pmap) = val.get_mut("provider").and_then(Value::as_object_mut) {
            pmap.insert("data_collection".into(), json!("deny"));
            pmap.insert("max_retention_days".into(), json!(0));
        }
        return val;
    } else if direct_mistral {
        body.remove("provider");
        if let Some(key) = cache_key(endpoint, opts) {
            body.insert("prompt_cache_key".into(), json!(key));
        }
    } else if !endpoint.provider_order.is_empty() && !body.contains_key("provider") {
        body.insert("provider".into(), json!({"order": endpoint.provider_order}));
    }

    Value::Object(body)
}

/// Which prompt cache a conversation's calls go to at Mistral's own API: the same for every call of one conversation on
/// one model, and nothing of the person in it. (EUrouter finds the same share with or without one: not sent there.)
fn cache_key(endpoint: &ModelEndpoint, opts: &CallOptions) -> Option<String> {
    use sha2::{Digest, Sha256};
    let folder = opts.dump_sessions_dir.as_ref()?.to_string_lossy();
    let key = format!("{folder}\0{}\0{}", opts.dump_session_id.as_ref()?, endpoint.model);
    Some(hex::encode(Sha256::digest(key))[..32].to_owned())
}

/// True when the endpoint speaks the native Anthropic Messages API (`api.anthropic.com/v1/messages`).
pub fn is_anthropic_endpoint(endpoint: &ModelEndpoint) -> bool {
    let p = endpoint.provider.trim().to_ascii_lowercase();
    matches!(p.as_str(), "anthropic" | "claude" | "claude-oauth")
        || endpoint.base_url.to_ascii_lowercase().contains("anthropic.com")
}

/// True when the endpoint speaks the OpenAI Responses API (`openai-codex` / `chatgpt.com/backend-api/codex`).
pub fn is_codex_responses_endpoint(endpoint: &ModelEndpoint) -> bool {
    let p = endpoint.provider.trim().to_ascii_lowercase();
    matches!(p.as_str(), "openai-codex" | "codex")
        || endpoint.base_url.to_ascii_lowercase().contains("/codex")
        || endpoint.base_url.trim_end_matches('/').ends_with("/responses")
}

/// Executes one chat-completion request (OpenAI-compatible, OpenAI Codex Responses, OR native Anthropic Messages),
/// invoking `on_delta` for visible text.
pub async fn chat_once<F>(
    http: &reqwest::Client,
    endpoint: &ModelEndpoint,
    messages: &[Value],
    tools: &[Value],
    opts: &CallOptions,
    allowed_recovery_tools: &HashSet<String>,
    on_delta: F,
) -> Result<LlmResponse, String>
where
    F: FnMut(&str),
{
    chat(&mut retry::Call::new(http, endpoint.wait), endpoint, messages, tools, opts, allowed_recovery_tools, on_delta).await
}

async fn chat<F>(
    call: &mut retry::Call<'_>,
    endpoint: &ModelEndpoint,
    messages: &[Value],
    tools: &[Value],
    opts: &CallOptions,
    allowed_recovery_tools: &HashSet<String>,
    mut on_delta: F,
) -> Result<LlmResponse, String>
where
    F: FnMut(&str),
{
    let messages = &*if endpoint.blind { Cow::Owned(without_photos(messages)) } else { Cow::Borrowed(messages) };
    // Each changed prompt for an empty reply has its own transport window.
    // The total number of requests is still shared, including those recoveries.
    let start = tokio::time::Instant::now();
    loop {
        let result = if is_anthropic_endpoint(endpoint) {
            chat_once_anthropic(call, endpoint, messages, tools, opts, &mut on_delta).await
        } else if is_codex_responses_endpoint(endpoint) {
            chat_once_openai_responses(call, endpoint, messages, tools, opts, &mut on_delta).await
        } else {
            chat_once_openai(call, endpoint, messages, tools, opts, allowed_recovery_tools, &mut on_delta).await
        };
        let failure = match result {
            Ok(reply) => return Ok(reply),
            Err(failure) => failure,
        };
        if failure.abandoned {
            let _ = super::ACTIVE_RUN.try_with(|run| run.estimate(messages, tools, 0));
        }
        if let Some(stop) = call.wait(failure, start, opts).await? {
            return Ok(stop);
        }
    }
}

// The native text adapters also receive Runs API arrays. Keep their text
// (including the leading clock) instead of silently sending an empty user.
fn user_text(message: &Value) -> std::borrow::Cow<'_, str> {
    match &message["content"] {
        Value::String(text) => text.as_str().into(),
        Value::Array(parts) => {
            parts.iter().filter_map(|p| p.get("text")?.as_str()).collect::<Vec<_>>().join("\n").into()
        }
        _ => "".into(),
    }
}

/// A model that does not see refuses a request with a photo in it, and every one after: words in its place.
fn without_photos(messages: &[Value]) -> Vec<Value> {
    let mut messages = messages.to_vec();
    let parts = messages.iter_mut().filter_map(|m| m.get_mut("content")?.as_array_mut()).flatten();
    for part in parts.filter(|p| p["type"] == "image_url") {
        *part = json!({"type": "text", "text": "[A photo is here: the model you run on can't see images.]"});
    }
    messages
}

/// A message with photos, in the provider's own parts: its words as `kind`, each photo's address through `photo`. None: words only.
fn with_photos(message: &Value, kind: &str, photo: impl Fn(&str) -> Value) -> Option<Value> {
    let parts = message["content"].as_array()?;
    parts.iter().any(|p| p["type"] == "image_url").then(|| {
        parts.iter().filter_map(|p| match p["image_url"]["url"].as_str() {
            Some(url) => Some(photo(url)),
            None => p["text"].as_str().filter(|t| !t.is_empty()).map(|t| json!({"type": kind, "text": t})),
        }).collect()
    })
}

/// A photo as Claude takes it: its type and its data apart, or its address.
fn claude_photo(url: &str) -> Value {
    let source = match url.strip_prefix("data:").and_then(|u| u.split_once(";base64,")) {
        Some((mime, data)) => json!({"type": "base64", "media_type": mime, "data": data}),
        None => json!({"type": "url", "url": url}),
    };
    json!({"type": "image", "source": source})
}

async fn chat_once_openai_responses<F>(
    call: &mut retry::Call<'_>,
    endpoint: &ModelEndpoint,
    messages: &[Value],
    tools: &[Value],
    opts: &CallOptions,
    mut on_delta: F,
) -> Result<LlmResponse, retry::Failure>
where
    F: FnMut(&str),
{
    let mut instructions = String::new();
    let mut input: Vec<Value> = Vec::new();
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" => {
                if let Some(s) = m.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    if !instructions.is_empty() {
                        instructions.push_str("\n\n");
                    }
                    instructions.push_str(s);
                }
            }
            "user" => {
                let content = with_photos(m, "input_text", |url| json!({"type": "input_image", "image_url": url}))
                    .unwrap_or_else(|| json!([{"type": "input_text", "text": user_text(m)}]));
                input.push(json!({"type": "message", "role": "user", "content": content}));
            }
            "assistant" => {
                if let Some(s) = m.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    input.push(json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": s}]}));
                }
                if let Some(tcs) = m.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let cid = tc.get("id").and_then(Value::as_str).unwrap_or("tc");
                        let name = tc.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("");
                        let args = tc.get("function").and_then(|f| f.get("arguments")).and_then(Value::as_str).unwrap_or("{}");
                        input.push(json!({"type": "function_call", "call_id": cid, "name": name, "arguments": args}));
                    }
                }
            }
            "tool" => {
                let cid = m.get("tool_call_id").and_then(Value::as_str).unwrap_or("");
                let output = m.get("content").and_then(Value::as_str).unwrap_or("");
                input.push(json!({"type": "function_call_output", "call_id": cid, "output": output}));
            }
            _ => {}
        }
    }
    if let Some(hint) = &opts.extra_user_hint {
        input.push(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": hint}]}));
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(endpoint.model));
    if !instructions.is_empty() {
        body.insert("instructions".into(), json!(instructions));
    }
    body.insert("input".into(), Value::Array(input));
    body.insert("stream".into(), json!(opts.stream));
    body.insert("store".into(), json!(false));

    if !opts.drop_tools && !tools.is_empty() {
        let rtools: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let f = t.get("function")?;
                Some(json!({
                    "type": "function",
                    "name": f.get("name")?.as_str()?,
                    "description": f.get("description").and_then(Value::as_str).unwrap_or(""),
                    "parameters": f.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                }))
            })
            .collect();
        body.insert("tools".into(), Value::Array(rtools));
    }

    let base = endpoint.base_url.trim_end_matches('/');
    let url = if base.ends_with("/responses") { base.to_string() } else { format!("{base}/responses") };
    let mut req = call.http
        .post(&url)
        .header("Content-Type", "application/json")
        .json(&Value::Object(body));
    if !endpoint.api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", endpoint.api_key));
    }
    let mut content = String::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut usage = CallUsage::default();
    let mut finish_reason = None;

    let mut byte_stream = match call.send(req, opts, "openai responses").await? {
        Reply::Finished(reply) => return Ok(reply),
        Reply::Stream(stream) => stream,
        Reply::Json(val) => {
            if let Some(u) = val.get("usage") {
                usage = responses_usage(u);
            }
            if let Some(items) = val.get("output").and_then(Value::as_array) {
                for item in items {
                    match item.get("type").and_then(Value::as_str).unwrap_or("") {
                        "message" => {
                            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                                for p in parts {
                                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                                        content.push_str(t);
                                    }
                                }
                            }
                        }
                        "function_call" => {
                            let id = item.get("call_id").or_else(|| item.get("id")).and_then(Value::as_str).unwrap_or("tc").to_string();
                            let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            let args = item.get("arguments").and_then(Value::as_str).unwrap_or("{}").to_string();
                            tool_calls.push(ToolCall { id, name, arguments: args });
                        }
                        _ => {}
                    }
                }
            }
            if !content.is_empty() {
                on_delta(&content);
            }
            return Ok(LlmResponse {
                native_silence: false,
                content,
                reasoning: String::new(),
                tool_calls,
                finish_reason: val.get("status").and_then(Value::as_str).map(str::to_string),
                usage,
                content_filtered: refused(val["incomplete_details"]["reason"].as_str()),
                call_markup_only: false,
                cut_calls: false,
                interrupted_by_steer: false,
                interrupted_by_cancel: false,
                interrupted_during_backoff: false,
            });
        }
    };

    // Streaming OpenAI Responses SSE
    let mut fc_by_item: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    let mut stream = ModelStream::default();

    while stream.read(
        &mut byte_stream, opts, fc_by_item.is_empty() && !content.is_empty(), "responses stream read error",
    ).await? {
        while let Some(ev) = stream.next_event(fc_by_item.is_empty() && !content.is_empty())? {
            retry::check_stream_error(&ev, content.is_empty() && fc_by_item.is_empty() && finish_reason.is_none())?;
            match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                "response.output_text.delta" => {
                    if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                        content.push_str(d);
                        on_delta(d);
                    }
                }
                "response.output_item.added" => {
                    if let Some(item) = ev.get("item") {
                        if item.get("type").and_then(Value::as_str) == Some("function_call") {
                            let key = item.get("id").and_then(Value::as_str).unwrap_or("fc").to_string();
                            let cid = item.get("call_id").and_then(Value::as_str).unwrap_or(&key).to_string();
                            let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            fc_by_item.insert(key, (cid, name, String::new()));
                        }
                    }
                }
                "response.function_call_arguments.delta" => {
                    let key = ev.get("item_id").and_then(Value::as_str).unwrap_or("fc");
                    if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                        if let Some(entry) = fc_by_item.get_mut(key) {
                            entry.2.push_str(d);
                        }
                    }
                }
                "response.failed" => retry::check_stream_error(&ev["response"], content.is_empty() && fc_by_item.is_empty())?,
                "response.completed" | "response.incomplete" => {
                    finish_reason = Some(match ev["response"]["incomplete_details"]["reason"].as_str() {
                        None => "stop",
                        Some("content_filter") => "content_filter",
                        Some(_) => "incomplete",
                    }.to_string());
                    if let Some(u) = ev.get("response").and_then(|r| r.get("usage")) {
                        usage = responses_usage(u);
                    }
                }
                _ => {}
            }
        }
    }
    let cut_calls = stream.cut_tools(&mut fc_by_item, finish_reason.is_some());
    for (_, (id, name, args)) in fc_by_item {
        tool_calls.push(ToolCall { id, name, arguments: if args.is_empty() { "{}".into() } else { args } });
    }
    Ok(LlmResponse {
        native_silence: false,
        content,
        reasoning: String::new(),
        tool_calls,
        content_filtered: refused(finish_reason.as_deref()),
        finish_reason,
        usage,
        call_markup_only: false,
        cut_calls,
        interrupted_by_steer: stream.steered,
        interrupted_by_cancel: stream.cancelled,
        interrupted_during_backoff: false,
    })
}

async fn chat_once_anthropic<F>(
    call: &mut retry::Call<'_>,
    endpoint: &ModelEndpoint,
    messages: &[Value],
    tools: &[Value],
    opts: &CallOptions,
    mut on_delta: F,
) -> Result<LlmResponse, retry::Failure>
where
    F: FnMut(&str),
{
    // Convert OpenAI-format messages + tools into Anthropic Messages payload with prompt caching.
    let mut system_blocks: Vec<Value> = Vec::new();
    let mut anthropic_msgs: Vec<Value> = Vec::new();

    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "system" => {
                if let Some(s) = m.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    system_blocks.push(json!({"type": "text", "text": s, "cache_control": {"type": "ephemeral"}}));
                }
            }
            "user" => {
                let content = with_photos(m, "text", claude_photo).unwrap_or_else(|| json!(user_text(m)));
                anthropic_msgs.push(json!({"role": "user", "content": content}));
            }
            "assistant" => {
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(s) = m.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    blocks.push(json!({"type": "text", "text": s}));
                }
                if let Some(tcs) = m.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or("tc");
                        let name = tc.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or("");
                        let raw_args = tc.get("function").and_then(|f| f.get("arguments")).and_then(Value::as_str).unwrap_or("{}");
                        let input: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));
                        blocks.push(json!({"type": "tool_use", "id": id, "name": name, "input": input}));
                    }
                }
                if !blocks.is_empty() {
                    anthropic_msgs.push(json!({"role": "assistant", "content": blocks}));
                }
            }
            "tool" => {
                let tc_id = m.get("tool_call_id").and_then(Value::as_str).unwrap_or("");
                let content = m.get("content").and_then(Value::as_str).unwrap_or("");
                let block = json!({"type": "tool_result", "tool_use_id": tc_id, "content": content});
                if let Some(last) = anthropic_msgs.last_mut() {
                    if last.get("role").and_then(Value::as_str) == Some("user") {
                        if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                            arr.push(block);
                            continue;
                        }
                    }
                }
                anthropic_msgs.push(json!({"role": "user", "content": [block]}));
            }
            _ => {}
        }
    }
    if let Some(hint) = &opts.extra_user_hint {
        anthropic_msgs.push(json!({"role": "user", "content": hint}));
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(endpoint.model));
    body.insert("max_tokens".into(), json!(8192));
    body.insert("stream".into(), json!(opts.stream));
    if !system_blocks.is_empty() {
        body.insert("system".into(), Value::Array(system_blocks));
    }
    body.insert("messages".into(), Value::Array(anthropic_msgs));

    if !opts.drop_tools && !tools.is_empty() {
        let mut atools: Vec<Value> = tools
            .iter()
            .filter_map(|t| {
                let f = t.get("function")?;
                Some(json!({
                    "name": f.get("name")?.as_str()?,
                    "description": f.get("description").and_then(Value::as_str).unwrap_or(""),
                    "input_schema": f.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                }))
            })
            .collect();
        if let Some(last) = atools.last_mut().and_then(Value::as_object_mut) {
            last.insert("cache_control".into(), json!({"type": "ephemeral"}));
        }
        body.insert("tools".into(), Value::Array(atools));
    }

    let base = endpoint.base_url.trim_end_matches('/');
    let url = if base.ends_with("/messages") { base.to_string() } else { format!("{base}/messages") };
    let payload = Value::Object(body);

    let mut req = call.http
        .post(&url)
        .header("Content-Type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .json(&payload);

    // Support both standard API key (`x-api-key`) and Claude OAuth token (`sk-ant-oat…` -> Bearer + oauth beta).
    let is_oauth = endpoint.api_key.starts_with("sk-ant-oat")
        || endpoint.provider.eq_ignore_ascii_case("claude-oauth");
    if is_oauth {
        req = req
            .header("Authorization", format!("Bearer {}", endpoint.api_key))
            .header("anthropic-beta", "oauth-2025-04-20,prompt-caching-2024-07-31");
    } else if !endpoint.api_key.is_empty() {
        req = req
            .header("x-api-key", &endpoint.api_key)
            .header("anthropic-beta", "prompt-caching-2024-07-31");
    }

    let mut content = String::new();
    let mut reasoning = String::new();
    let mut usage = CallUsage::default();
    let mut finish_reason = None;
    let mut tool_calls: Vec<ToolCall> = Vec::new();

    let mut byte_stream = match call.send(req, opts, "anthropic").await? {
        Reply::Finished(reply) => return Ok(reply),
        Reply::Stream(stream) => stream,
        Reply::Json(val) => {
            if let Some(u) = val.get("usage") {
                usage = anthropic_usage(u);
            }
            finish_reason = val.get("stop_reason").and_then(Value::as_str).map(str::to_string);
            if let Some(blocks) = val.get("content").and_then(Value::as_array) {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                content.push_str(t);
                            }
                        }
                        "thinking" => {
                            if let Some(t) = b.get("thinking").and_then(Value::as_str) {
                                reasoning.push_str(t);
                            }
                        }
                        "tool_use" => {
                            let id = b.get("id").and_then(Value::as_str).unwrap_or("tc").to_string();
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            let args = b.get("input").map(|v| v.to_string()).unwrap_or_else(|| "{}".into());
                            tool_calls.push(ToolCall { id, name, arguments: args });
                        }
                        _ => {}
                    }
                }
            }
            if !content.is_empty() {
                on_delta(&content);
            }
            return Ok(LlmResponse {
                native_silence: false,
                content,
                reasoning,
                tool_calls,
                content_filtered: refused(finish_reason.as_deref()),
                finish_reason,
                usage,
                call_markup_only: false,
                cut_calls: false,
                interrupted_by_steer: false,
                interrupted_by_cancel: false,
                interrupted_during_backoff: false,
            });
        }
    };

    // Streaming Anthropic SSE (`message_start`, `content_block_start`, `content_block_delta`, `message_delta`)
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut stream = ModelStream::default();

    while stream.read(
        &mut byte_stream, opts, tc_acc.is_empty() && !content.is_empty(), "anthropic stream read error",
    ).await? {
        while let Some(ev) = stream.next_event(tc_acc.is_empty() && !content.is_empty())? {
            retry::check_stream_error(&ev, content.is_empty() && tc_acc.is_empty() && finish_reason.is_none())?;
            match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                "message_start" => {
                    if let Some(u) = ev.get("message").and_then(|m| m.get("usage")) {
                        usage = anthropic_usage(u);
                    }
                }
                "content_block_start" => {
                    let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(cb) = ev.get("content_block") {
                        if cb.get("type").and_then(Value::as_str) == Some("tool_use") {
                            let id = cb.get("id").and_then(Value::as_str).unwrap_or("tc").to_string();
                            let name = cb.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                            tc_acc.insert(idx, (id, name, String::new()));
                        }
                    }
                }
                "content_block_delta" => {
                    let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(delta) = ev.get("delta") {
                        match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text_delta" => {
                                if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                    content.push_str(t);
                                    on_delta(t);
                                }
                            }
                            "thinking_delta" => {
                                if let Some(t) = delta.get("thinking").and_then(Value::as_str) {
                                    reasoning.push_str(t);
                                }
                            }
                            "input_json_delta" => {
                                if let Some(part) = delta.get("partial_json").and_then(Value::as_str) {
                                    if let Some(entry) = tc_acc.get_mut(&idx) {
                                        entry.2.push_str(part);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "message_delta" => {
                    if let Some(sr) = ev.get("delta").and_then(|d| d.get("stop_reason")).and_then(Value::as_str) {
                        finish_reason = Some(sr.to_string());
                    }
                    if let Some(u) = ev.get("usage") {
                        if let Some(o) = u.get("output_tokens").and_then(Value::as_i64) {
                            usage.output_tokens = o;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let cut_calls = stream.cut_tools(&mut tc_acc, finish_reason.as_deref() == Some("tool_use"));
    for (_, (id, name, args)) in tc_acc {
        tool_calls.push(ToolCall { id, name, arguments: if args.is_empty() { "{}".into() } else { args } });
    }
    Ok(LlmResponse {
        native_silence: false,
        content,
        reasoning,
        tool_calls,
        content_filtered: refused(finish_reason.as_deref()),
        finish_reason,
        usage,
        call_markup_only: false,
        cut_calls,
        interrupted_by_steer: stream.steered,
        interrupted_by_cancel: stream.cancelled,
        interrupted_during_backoff: false,
    })
}

pub(super) const FINISH: &str = "finish_silently";

// Provider overrides are merged last. A replaced conversation or tool list
// cannot establish that the launcher offered this decision on this request.
pub(crate) fn supports_routine_finish(endpoint: &ModelEndpoint) -> bool {
    !is_anthropic_endpoint(endpoint) && !is_codex_responses_endpoint(endpoint)
        && !["messages", "tools", "tool_choice", "functions", "function_call", "stream"]
            .iter().any(|key| endpoint.extra_body.contains_key(*key))
}

fn clean_message(msg: &Value) -> bool {
    msg.is_object() && (msg["content"].is_null() || msg["content"] == "")
        && msg["refusal"].is_null() && msg["function_call"].is_null() && msg["audio"].is_null()
        && (msg["role"].is_null() || msg["role"] == "assistant")
        && (msg["tool_calls"].is_null() || msg["tool_calls"].is_array())
}

fn valid_finish(id: &str, name: &str, args: &str) -> bool {
    name == FINISH && !id.trim().is_empty()
        && serde_json::from_str::<Value>(args).is_ok_and(|v| v.as_object().is_some_and(|o| o.is_empty()))
}

fn native_finish(id: &Value, function: &Value) -> bool {
    valid_finish(
        id.as_str().unwrap_or_default(),
        function["name"].as_str().unwrap_or_default(),
        function["arguments"].as_str().unwrap_or_default(),
    )
}

/// Executes one OpenAI-compatible chat-completion request (streaming SSE or non-streaming JSON).
async fn chat_once_openai<F>(
    call: &mut retry::Call<'_>,
    endpoint: &ModelEndpoint,
    messages: &[Value],
    tools: &[Value],
    opts: &CallOptions,
    allowed_recovery_tools: &HashSet<String>,
    mut on_delta: F,
) -> Result<LlmResponse, retry::Failure>
where
    F: FnMut(&str),
{
    let url = format!("{}/chat/completions", endpoint.base_url.trim_end_matches('/'));
    let mut payload = build_payload(endpoint, messages, tools, opts);
    if call.needs_reasoning {
        crate::model_route::enable_low(&mut payload);
    }
    if call.no_effort {
        payload.as_object_mut().and_then(|body| body.remove("reasoning_effort"));
    }

    // Optional request dump for `token-lab` (`HERMES_DUMP_REQUESTS=1`).
    // Never persist a transient browser frame, even in a lab request dump.
    if std::env::var("HERMES_DUMP_REQUESTS").as_deref() == Ok("1")
        && !messages
            .iter()
            .any(|message| message.pointer("/content/0/text").and_then(Value::as_str) == Some(super::FRAME_NOTE))
    {
        let dir = opts
            .dump_sessions_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| std::env::var("HERMES_DUMP_DIR").ok())
            .unwrap_or_else(|| format!("{}/.hermes/profiles/agent/sessions", crate::py::expanduser("~")));
        let _ = std::fs::create_dir_all(&dir);
        let now_utc = chrono::Utc::now();
        let ts_fmt = now_utc.format("%Y%m%d_%H%M%S_%6f");
        let sid_clean: String = opts
            .dump_session_id
            .as_deref()
            .unwrap_or("rust")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let path = format!("{dir}/request_dump_{sid_clean}_{ts_fmt}.json");
        let wrapper = json!({
            "timestamp": now_utc.to_rfc3339(),
            "session_id": sid_clean,
            "reason": "api",
            "request": {
                "method": "POST",
                "url": url,
                "headers": {},
                "body": payload,
            }
        });
        let body = serde_json::to_string_pretty(&wrapper).unwrap_or_default();
        let _ = crate::py::write_with_mode(&path, body.as_bytes(), 0o600);
    }

    let http = call.http;
    let request = |body: &Value| {
        let mut req = http.post(&url).json(body);
        if !endpoint.api_key.is_empty() {
            req = req.bearer_auth(&endpoint.api_key);
        }
        req
    };
    // Share the transport budget and cancellation checks with all other retries.
    // Remember the refusal for the rest of this call, including empty-stream recovery.
    let reply = match call.send(request(&payload), opts, "model").await {
        Err(err) if err.mandatory_reasoning && !call.needs_reasoning && !call.exhausted()
            && crate::model_route::enable_low(&mut payload) => {
            call.needs_reasoning = true;
            call.send(request(&payload), opts, "model").await?
        }
        // A server that doesn't know the field, or not this level: its own default, rather than no answer. Never at the
        // offer's router: GLM without its « low » costs more.
        Err(err) if err.refused && !call.no_effort && !call.exhausted()
            && !crate::model_route::pins(&endpoint.base_url)
            && payload.as_object_mut().is_some_and(|body| body.remove("reasoning_effort").is_some()) => {
            call.no_effort = true;
            call.send(request(&payload), opts, "model").await?
        }
        result => result?,
    };

    let offered = !opts.drop_tools && tools.last().is_some_and(|t| t["function"]["name"] == FINISH)
        && !allowed_recovery_tools.contains(FINISH);
    let mut byte_stream = match reply {
        Reply::Finished(reply) => return Ok(reply),
        Reply::Stream(stream) => stream,
        Reply::Json(mut val) => {
            if let Some(message) = val.pointer_mut("/choices/0/message") {
                plain_content(message);
            }
            let usage = extract_usage(&val);
            let choice = val.get("choices").and_then(Value::as_array).and_then(|a| a.first());
            let finish_reason = choice.and_then(|c| c.get("finish_reason")).and_then(Value::as_str).map(str::to_string);
            let msg = choice.and_then(|c| c.get("message"));
            let raw_content = msg.and_then(|m| m.get("content")).and_then(Value::as_str).unwrap_or("").to_string();
            let mut reasoning = msg
                .and_then(reasoning_text)
                .unwrap_or("")
                .to_string();
            let mut tool_calls = Vec::new();
            if let Some(arr) = msg.and_then(|m| m.get("tool_calls")).and_then(Value::as_array) {
                for tc in arr {
                    let id = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4().simple()));
                    let f = tc.get("function");
                    let name = f.and_then(|x| x.get("name")).and_then(Value::as_str).unwrap_or("").to_string();
                    let args = f
                        .and_then(|x| x.get("arguments"))
                        .filter(|a| !a.is_null())
                        .map(|a| if let Some(s) = a.as_str() { s.to_string() } else { a.to_string() })
                        .unwrap_or_else(|| "{}".into());
                    tool_calls.push(ToolCall { id, name, arguments: args });
                }
            }
            let (content, inline_think) = strip_inline_think(&raw_content);
            if reasoning.is_empty() && !inline_think.is_empty() {
                reasoning = inline_think;
            }
            let mut call_markup_only = false;
            let final_content = if tool_calls.is_empty() && !raw_content.is_empty() {
                let (rec, markup) = recover_leaked_tool_calls(&raw_content, endpoint, allowed_recovery_tools);
                call_markup_only = markup;
                if !rec.is_empty() || markup {
                    tool_calls = rec;
                    String::new()
                } else {
                    content
                }
            } else {
                content
            };
            if !final_content.is_empty() && tool_calls.is_empty() {
                on_delta(&final_content);
            }
            let content_filtered = refused(finish_reason.as_deref());
            let native_silence = offered
                && finish_reason.as_deref() == Some("tool_calls")
                && val["error"].is_null()
                && (val["choices"][0]["index"].is_null() || val["choices"][0]["index"] == 0)
                && val["choices"].as_array().is_some_and(|a| a.len() == 1)
                && msg.is_some_and(|m| {
                    let call = &m["tool_calls"][0];
                    clean_message(m) && m["role"] == "assistant"
                        && m["tool_calls"].as_array().is_some_and(|a| a.len() == 1)
                        && call["type"] == "function"
                        && native_finish(&call["id"], &call["function"])
                });
            return Ok(LlmResponse {
                native_silence,
                content: final_content,
                reasoning,
                tool_calls,
                finish_reason,
                usage,
                content_filtered,
                call_markup_only,
                cut_calls: false,
                interrupted_by_steer: false,
                interrupted_by_cancel: false,
                interrupted_during_backoff: false,
            });
        }
    };

    // Streaming SSE parsing (patch 0025: line-start-only SSE-echo guard so French `" :"` tokens stream immediately!).
    let mut raw_content = String::new();
    let mut reasoning = String::new();
    let mut clean = offered;
    let mut function = false;
    let mut tc_acc: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut usage = CallUsage::default();
    let mut stream = ModelStream::default();
    let mut in_think_tag = false;
    let mut inspect_opening = allows_leaked_tool_recovery(endpoint);
    let mut held_markup = false;
    let mut at_line_start = true;
    let mut pending_stream = String::new();

    while stream.read(
        &mut byte_stream, opts, tc_acc.is_empty() && !raw_content.is_empty(), "model stream read failed",
    ).await? {
        while let Some(mut v) = stream.next_event(tc_acc.is_empty() && !raw_content.is_empty())? {
            retry::check_stream_error(&v, raw_content.is_empty() && tc_acc.is_empty() && finish_reason.is_none())?;
            if let Some(delta) = v.pointer_mut("/choices/0/delta") {
                plain_content(delta);
            }
            clean = clean
                && v["choices"].as_array().is_some_and(|a| a.len() == 1 || (a.is_empty() && v["usage"].is_object()));
            let u = extract_usage(&v);
            if u.input_tokens > 0 || u.output_tokens > 0 {
                usage = u;
            }
            let Some(choice) = v.get("choices").and_then(Value::as_array).and_then(|a| a.first()) else {
                continue;
            };
            clean = clean && finish_reason.is_none() && clean_message(&choice["delta"])
                && (choice["index"].is_null() || choice["index"] == 0)
                && (choice["finish_reason"].is_null() || choice["finish_reason"].is_string());
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                // the provider lost it on the way: a failed call, as a cut connection (with a tool call, asked again below)
                if fr == "network_error" && tc_acc.is_empty() {
                    retry::check_stream_error(&json!({"error": {"code": 503, "message": fr}}), raw_content.is_empty())?;
                }
                finish_reason = Some(fr.to_string());
            }
            let Some(delta) = choice.get("delta") else { continue };
            if let Some(rc) = reasoning_text(delta) {
                reasoning.push_str(rc);
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                for tc in tcs {
                    if clean {
                        let f = &tc["function"];
                        clean = tcs.len() == 1 && tc["index"] == 0
                            && (tc["type"].is_null() || tc["type"] == "function")
                            && (tc["id"].is_null() || tc["id"].is_string())
                            && f.is_object() && (f["name"].is_null() || f["name"].is_string())
                            && (f["arguments"].is_null() || f["arguments"].is_string());
                        function |= tc["type"] == "function";
                    }
                    let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let entry = tc_acc.entry(idx).or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = tc.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            clean &= entry.0.is_empty();
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(f) = tc.get("function") {
                        if let Some(n) = f.get("name").and_then(Value::as_str) {
                            entry.1.push_str(n);
                        }
                        match f.get("arguments") {
                            None | Some(Value::Null) => {}
                            Some(Value::String(a)) => entry.2.push_str(a),
                            Some(other) => entry.2.push_str(&other.to_string()),
                        }
                    }
                }
            }
            if let Some(c) = delta.get("content").and_then(Value::as_str) {
                if !c.is_empty() {
                    raw_content.push_str(c);
                    // A custom server can split even the opening "<" from "tool_call>". Once an
                    // answer starts like markup, only the complete reply distinguishes an unreadable
                    // call from an example with prose. Ordinary words still stream immediately.
                    if held_markup {
                        continue;
                    }
                    if inspect_opening && !in_think_tag {
                        let start = c.trim_start();
                        if start.is_empty() {
                            continue;
                        }
                        if start.starts_with('<') {
                            // A standalone thought delimiter is handled by the existing stream filter.
                            if !matches!(start, "<think>" | "<THINK>") {
                                held_markup = true;
                                continue;
                            }
                        } else {
                            inspect_opening = false;
                        }
                    }
                    // Suppress streaming of inline `<think>` or raw leaked tool-call markup, while streaming normal
                    // French text (including mid-line `" :"`) immediately!
                    if c.contains("<think>") || c.contains("<THINK>") {
                        in_think_tag = true;
                    }
                    if in_think_tag {
                        if c.contains("</think>") || c.contains("</THINK>") {
                            in_think_tag = false;
                            // Text on the same chunk as the closing tag may start a tool call.
                            if inspect_opening && !c.trim_end().to_ascii_lowercase().ends_with("</think>") {
                                held_markup = true;
                            }
                        }
                        continue;
                    }
                    let looks_like_markup = raw_content.trim_start().starts_with("<tool_call>")
                        || raw_content.trim_start().starts_with("<｜")
                        || raw_content.trim_start().starts_with("<|");
                    if looks_like_markup {
                        continue;
                    }
                    // Patch 0025: only treat `:` as potential SSE-echo at line start (column 0), NEVER mid-sentence!
                    if at_line_start && c.starts_with(':') {
                        pending_stream.push_str(c);
                        continue;
                    }
                    if !pending_stream.is_empty() {
                        on_delta(&pending_stream);
                        pending_stream.clear();
                    }
                    on_delta(c);
                    at_line_start = c.ends_with('\n') || c.ends_with('\r');
                }
            }
        }
    }
    if !pending_stream.is_empty() {
        on_delta(&pending_stream);
    }

    let complete = matches!(finish_reason.as_deref(), Some("tool_calls" | "stop"))
        || (stream.done && finish_reason.is_none());
    let cut_calls = stream.cut_tools(&mut tc_acc, complete);
    let native_silence = clean && stream.done && !stream.malformed && function && stream.lines.is_blank()
        && !stream.steered && !stream.cancelled
        && finish_reason.as_deref() == Some("tool_calls")
        && tc_acc.len() == 1 && tc_acc.get(&0).is_some_and(|(id, name, args)| {
            valid_finish(id, name, args)
        });
    let mut tool_calls: Vec<ToolCall> = tc_acc
        .into_values()
        .map(|(id, name, args)| ToolCall {
            id: if id.is_empty() { format!("call_{}", uuid::Uuid::new_v4().simple()) } else { id },
            name,
            arguments: if args.trim().is_empty() { "{}".into() } else { args },
        })
        .collect();

    let (clean_content, inline_think) = strip_inline_think(&raw_content);
    if reasoning.is_empty() && !inline_think.is_empty() {
        reasoning = inline_think;
    }

    let mut call_markup_only = false;
    let final_content = if tool_calls.is_empty() && !raw_content.is_empty() {
        let (rec, markup) = recover_leaked_tool_calls(&raw_content, endpoint, allowed_recovery_tools);
        call_markup_only = markup;
        if !rec.is_empty() || markup {
            tool_calls = rec;
            String::new()
        } else {
            clean_content
        }
    } else {
        clean_content
    };

    if held_markup && !final_content.is_empty() && tool_calls.is_empty() {
        on_delta(&final_content);
    }
    let content_filtered = refused(finish_reason.as_deref());
    Ok(LlmResponse {
        native_silence,
        content: final_content,
        reasoning,
        tool_calls,
        finish_reason,
        usage,
        content_filtered,
        call_markup_only,
        cut_calls,
        interrupted_by_steer: stream.steered,
        interrupted_by_cancel: stream.cancelled,
        interrupted_during_backoff: false,
    })
}

const INCOMPLETE_CALL: &str = "incomplete tool call in model stream";
// Last in the request: the cached start of the prompt stays the same.
const SEND_AGAIN: &str = "Your last tool call arrived incomplete, so nothing ran. Send it again with complete JSON arguments, \
    in smaller parts if it was cut for length. Do not repeat the text you already wrote.";

/// What one step asks the model, and what its replies with a cut call already showed.
struct Asked<'a> {
    messages: Cow<'a, [Value]>,
    shown: String,
}

/// `chat`, asked again while the reply's tool calls are cut or malformed: nothing of them ran. The tries share the
/// call's limit, and each one is counted.
#[allow(clippy::too_many_arguments)]
async fn chat_whole<F, U>(
    call: &mut retry::Call<'_>,
    endpoint: &ModelEndpoint,
    asked: &mut Asked<'_>,
    tools: &[Value],
    opts: &CallOptions,
    allowed_recovery_tools: &HashSet<String>,
    on_delta: &mut F,
    on_usage: &mut U,
) -> Result<LlmResponse, String>
where
    F: FnMut(&str),
    U: FnMut(&CallUsage),
{
    let again = CallOptions {
        extra_user_hint: Some(match &opts.extra_user_hint {
            Some(hint) => format!("{hint}\n{SEND_AGAIN}"),
            None => SEND_AGAIN.into(),
        }),
        ..opts.clone()
    };
    let mut opts = opts;
    loop {
        let before = asked.shown.len();
        let shown = &mut asked.shown;
        let mut resp = chat(call, endpoint, &asked.messages, tools, opts, allowed_recovery_tools, |text: &str| {
            if before > 0 && shown.len() == before {
                shown.push_str("\n\n");
                on_delta("\n\n");
            }
            shown.push_str(text);
            on_delta(text);
        }).await?;
        if !resp.interrupted_during_backoff {
            on_usage(&resp.usage);
        }
        for call in resp.tool_calls.iter_mut().filter(|c| c.arguments.trim() == "null") {
            call.arguments = "{}".into();   // a tool without parameters
        }
        if resp.content_filtered || !resp.incomplete() {
            asked.shown.truncate(before);
            if before > 0 && resp.answers() {
                resp.content = format!("{}\n\n{}", asked.shown, resp.content).trim_end().to_owned();
            } else if before > 0 && call.exhausted() {
                return Err(INCOMPLETE_CALL.into());
            }
            return Ok(resp);
        }
        tracing::warn!(model = %endpoint.model, "incomplete tool call, asking again");
        // A cut stream has no count: estimate it for the money limit, as for an interrupted one.
        if resp.usage.total_tokens() == 0 {
            let output = resp.content.len() + resp.reasoning.len()
                + resp.tool_calls.iter().map(|c| c.arguments.len()).sum::<usize>();
            let _ = super::ACTIVE_RUN.try_with(|run| run.estimate(&asked.messages, tools, output));
        }
        // Without tools (the line that explains a stop), there is no call to send again.
        if call.exhausted() || tools.is_empty() {
            return Err(INCOMPLETE_CALL.into());
        }
        if asked.shown.trim().is_empty() {
            asked.shown.clear();
        } else if asked.shown.len() > before {
            let reasoning = Some(resp.reasoning.as_str()).filter(|r| !r.is_empty());
            let messages = asked.messages.to_mut();
            if before > 0 {
                messages.pop();
            }
            messages.push(super::assistant_message(&asked.shown, reasoning, None));
        }
        opts = &again;
    }
}

/// Calls the model with automatic empty-reply & swallowed-stream resilience (patch 0010),
/// with optional immediate stream cut on mid-turn user steer or explicit user Stop (D-n4, D-n5).
#[allow(clippy::too_many_arguments)]
pub async fn chat_with_resilience_interruptible<F, U>(
    http: &reqwest::Client,
    endpoint: &ModelEndpoint,
    messages: &[Value],
    direct_tools: &[Value],
    all_tools_expanded: &[Value],
    base_reasoning: Option<Value>,
    stream: bool,
    allowed_recovery_tools: &HashSet<String>,
    dump_ctx: Option<(&std::path::Path, &str)>,
    stream_interrupt: Option<StreamInterruptHandle>,
    clock_update: impl Fn() -> Option<String>,
    mut on_delta: F,
    mut on_usage: U,
) -> Result<LlmResponse, String>
where
    F: FnMut(&str),
    U: FnMut(&CallUsage),
{
    let opts = CallOptions {
        no_retry: false,
        reasoning: base_reasoning.clone(),
        stream,
        disable_thinking_for_recovery: false,
        drop_tools: false,
        // The providers all append this hint after the last result. Never
        // change a stored row, tool JSON or system prefix to refresh the time.
        extra_user_hint: clock_update(),
        dump_sessions_dir: dump_ctx.map(|(d, _)| d.to_path_buf()),
        dump_session_id: dump_ctx.map(|(_, s)| s.to_string()),
        stream_interrupt,
    };
    let mut call = retry::Call::new(http, endpoint.wait);
    let mut asked = Asked { messages: Cow::Borrowed(messages), shown: String::new() };
    let mut resp = chat_whole(&mut call, endpoint, &mut asked, direct_tools, &opts, allowed_recovery_tools, &mut on_delta, &mut on_usage).await?;
    if resp.answers() || call.exhausted() {
        return Ok(resp);
    }

    // Swallowed stream retry (patch 0010): completion_tokens > 0 with nothing visible -> retry non-streaming once.
    if stream && !resp.call_markup_only && resp.usage.output_tokens > 0 && resp.reasoning.is_empty() {
        tracing::warn!(model = %endpoint.model, output_tokens = resp.usage.output_tokens, "swallowed stream reply, retrying non-streaming");
        let ns_opts = CallOptions {
            stream: false,
            extra_user_hint: clock_update(),
            ..opts.clone()
        };
        resp = chat_whole(&mut call, endpoint, &mut asked, direct_tools, &ns_opts, allowed_recovery_tools, &mut on_delta, &mut on_usage).await?;
        if resp.answers() || call.exhausted() {
            return Ok(resp);
        }
    }

    let mut expand_all = resp.call_markup_only && all_tools_expanded.len() > direct_tools.len();

    // Up to 2 changed retries (never identical payloads, thinking off / GLM floored to `low`).
    for retry_idx in 1..=2 {
        tracing::warn!(model = %endpoint.model, retry = retry_idx, expand_all, "empty model reply, running changed recovery retry");
        let tools_for_try = if expand_all { all_tools_expanded } else { direct_tools };
        let drop_tools = retry_idx == 2 && !expand_all;
        let hint = if retry_idx == 1 {
            "Your previous response was empty. Please reply concisely in plain text or call one of the available tools (or use `tool_search` if you need another tool)."
        } else {
            "Please provide a direct plain-text answer to the user now."
        };
        let retry_opts = CallOptions {
            no_retry: false,
            reasoning: None,
            stream: false,
            disable_thinking_for_recovery: true,
            drop_tools,
            extra_user_hint: Some(match clock_update() {
                Some(line) => format!("{line}\n{hint}"),
                None => hint.to_string(),
            }),
            dump_sessions_dir: opts.dump_sessions_dir.clone(),
            dump_session_id: opts.dump_session_id.clone(),
            stream_interrupt: opts.stream_interrupt.clone(),
        };
        resp = chat_whole(&mut call, endpoint, &mut asked, tools_for_try, &retry_opts, allowed_recovery_tools, &mut on_delta, &mut on_usage).await?;
        if resp.answers() || call.exhausted() {
            return Ok(resp);
        }
        if resp.call_markup_only && all_tools_expanded.len() > direct_tools.len() {
            expand_all = true;
        }
    }

    Ok(resp)
}

/// Fallback deterministic short title from the person's first message when the title model returns a bad/trivial title.
fn fallback_title_from_message(clean: &str) -> Option<String> {
    let flat = crate::threads::timeline::title_text(clean)?;
    if flat.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (idx, word) in flat.split_whitespace().enumerate() {
        if idx >= 6 {
            break;
        }
        let next_len = out.chars().count() + usize::from(!out.is_empty()) + word.chars().count();
        if next_len > 52 && !out.is_empty() {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    let trimmed = out
        .trim_end_matches(['.', ',', ';', ':', '!', '?', '¿', '¡'])
        .trim()
        .to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// D-n1: sanitizes a model-generated conversation title, rejecting trivial acknowledgments ("OK", "Oui") or
/// conversational answers/refusals ("Je ne peux pas savoir comment s'appelle votre chat…"), falling back to a
/// clean snippet of the user's message.
pub fn sanitize_generated_title(raw: &str, fallback_msg: &str) -> Option<String> {
    let (without_think, _) = strip_inline_think(raw);
    let first_line = without_think.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut cand = first_line
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '«' | '»' | '“' | '”' | '*' | '`') || c.is_whitespace())
        .to_string();
    for prefix in ["Titre :", "Titre:", "Title:", "Title :", "Sujet :", "Sujet:"] {
        if let Some(rest) = cand.strip_prefix(prefix) {
            cand = rest.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '«' | '»' | '“' | '”')).trim().to_string();
        }
    }
    cand = cand.trim_end_matches('.').trim().to_string();

    let low = cand.to_lowercase();
    const TRIVIAL: &[&str] = &[
        "ok", "okay", "oui", "yes", "non", "no", "merci", "thanks", "thank you", "bonjour", "salut",
        "hello", "hi", "bien", "d'accord", "compris", "entendu", "noted", "sure", "parfait", "super",
        "génial", "great", "done", "fait", "aucun", "none", "n/a", "-",
    ];
    const ANSWER_PREFIXES: &[&str] = &[
        "je ne peux pas", "je ne sais pas", "je suis désolé", "je n'ai pas", "désolé", "bien sûr",
        "voici ", "bonjour", "salut", "i cannot", "i can't", "i don't know", "i am sorry", "i'm sorry",
        "sorry", "of course", "sure,", "here is", "here's", "ich kann nicht", "ich weiß nicht",
        "es tut mir leid", "no puedo", "no sé", "lo siento",
    ];
    let word_count = cand.split_whitespace().count();
    let is_bad = cand.is_empty()
        || !cand.chars().any(char::is_alphabetic)
        || crate::threads::timeline::has_machinery(&cand)
        || low.starts_with("bip tip")
        || low.starts_with("bip:tip")
        || TRIVIAL.contains(&low.as_str())
        || ANSWER_PREFIXES.iter().any(|p| low.starts_with(p))
        || cand.contains('?')
        || cand.contains('¿')
        || (cand.chars().count() > 65 && word_count > 10);

    if is_bad {
        fallback_title_from_message(fallback_msg)
    } else {
        Some(cand.chars().take(80).collect())
    }
}

/// Generates a short conversation title (3–6 words) respecting GLM's `low` reasoning floor (patch 0011).
/// Returns `(title, usage)` so EVERY title API call is billed to the session counters (`sessions.api_call_count`
/// + `session_model_usage`, Claude Step 3b #1).
pub async fn generate_title(
    http: &reqwest::Client,
    endpoint: &ModelEndpoint,
    first_user_msg: &str,
) -> (Option<String>, Option<CallUsage>) {
    let Some(clean) = crate::threads::timeline::title_text(first_user_msg) else {
        return (None, None);
    };
    let snippet: String = clean.chars().take(400).collect();
    let system = "Give a very short conversation title (3 to 6 words, same language as the message, no quotes, no trailing period). You are a title generator: never answer the message, never converse, never say OK or acknowledge.";
    let user = format!("Write a short 3-to-6-word topic title for a conversation starting with the message below. Do NOT answer it:\n<message>\n{snippet}\n</message>");
    match short_answer(http, endpoint, false, system, &user).await {
        Ok(resp) => (sanitize_generated_title(&resp.content, &clean), Some(resp.usage)),
        Err(_) => (fallback_title_from_message(&clean), None),
    }
}

/// One short answer with no tool nor thinking (`low` for GLM, patch 0011).
pub async fn short_answer(
    http: &reqwest::Client, endpoint: &ModelEndpoint, once: bool, system: &str, user: &str,
) -> Result<LlmResponse, String> {
    let msgs = [json!({"role": "system", "content": system}), json!({"role": "user", "content": user})];
    let opts = CallOptions {
        no_retry: once,
        reasoning: None,
        stream: false,
        disable_thinking_for_recovery: true,
        drop_tools: true,
        extra_user_hint: None,
        dump_sessions_dir: None,
        dump_session_id: None,
        stream_interrupt: None,
    };
    chat_once(http, endpoint, &msgs, &[], &opts, &HashSet::new(), |_| {}).await
}

#[test]
fn usage_shapes_agree_on_prompt_cost_and_hermes_storage() {
    use crate::background_turn::TurnTokens;
    use crate::task_cost::Prices;
    let prices = Prices { input: 1.0, cached: 0.1, output: 2.0 };
    for usage in [
        extract_usage(&json!({"usage":{"prompt_tokens":1000,"completion_tokens":50,
            "prompt_tokens_details":{"cached_tokens":400,"cache_write_tokens":100}}})),
        extract_usage(&json!({"usage":{"prompt_tokens":1000,"completion_tokens":50,
            "prompt_cache_hit_tokens":400,"cache_creation_input_tokens":100}})),
        responses_usage(&json!({"input_tokens":1000,"output_tokens":50,
            "input_tokens_details":{"cached_tokens":400,"cache_creation_tokens":100}})),
        anthropic_usage(&json!({"input_tokens":500,"output_tokens":50,
            "cache_read_input_tokens":400,"cache_creation_input_tokens":100})),
    ] {
        assert_eq!(usage.uncached_input(), 500);
        let mut counters = json!(usage);
        let live = TurnTokens::of_usage(&counters).unwrap();
        assert_eq!(live, TurnTokens { input: 1000, cached: 400, output: 50 });
        counters["input_tokens"] = json!(usage.uncached_input());
        assert_eq!(TurnTokens::of_session(counters.as_object().unwrap()), live);
        assert_eq!(prices.cost(live.input, live.cached, live.output), 740.0 / 1e6);
    }
}

#[cfg(test)]
mod retry_tests;
