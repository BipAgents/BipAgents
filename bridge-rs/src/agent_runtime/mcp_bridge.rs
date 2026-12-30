//! In-process MCP bridge caller (zero TCP sockets, zero 5s polling!) + on-demand stealth browser proxy
//! + external MCP HTTP client.
//!
//! All 7 internal bridge MCP routers (`bipagents`, `bipagents_files`, `bipagents_pay`, `bipagents_vault`,
//! `bipagents_connectors`, `bipconn_*`, `bipagents_checkout`, `bipagents_link`) are called directly in-process
//! via `tower::ServiceExt::oneshot`, including full MCP `elicitation/create` SSE streaming -> `approval.request`
//! (`pattern_key: "mcp_elicitation"`, patch 0036) for card payments and checkout handovers!

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex as AsyncMutex;
use tower::ServiceExt;

use super::profile::{LoadedProfile, McpServerSpec};
use super::tools::{ToolDef, ToolSource};

pub type ElicitCallback = Arc<
    dyn Fn(String, String) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync,
>;

const INTERNAL_PATHS: &[&str] = &[
    "/v1/agent-tools/mcp",
    "/v1/agent-tools/files",
    "/v1/agent-tools/pay",
    "/v1/agent-tools/vault",
    "/v1/agent-tools/connectors",
    "/v1/agent-tools/connector/",
    "/v1/agent-tools/checkout",
    "/v1/agent-tools/link",
];

/// Returns the internal router path if `url` points at one of `bipbridge`'s own MCP servers.
pub fn internal_mcp_path(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let path = parsed.path();
    let is_internal = INTERNAL_PATHS.iter().any(|p| path == *p || path.starts_with(p));
    if !is_internal {
        return None;
    }
    match parsed.query() {
        Some(q) if !q.is_empty() => Some(format!("{path}?{q}")),
        _ => Some(path.to_string()),
    }
}

type Replies = Arc<Mutex<Option<HashMap<u64, tokio::sync::mpsc::UnboundedSender<Value>>>>>;
/// The browser's question in the middle of a call (second_look.rs), and its answer.
pub type Asked<'a> = &'a (dyn Fn(Value) -> futures::future::BoxFuture<'a, Value> + Send + Sync);

struct Reply {
    id: u64,
    replies: Replies,
    receiver: tokio::sync::mpsc::UnboundedReceiver<Value>,
}

impl Reply {
    async fn wait(&mut self, timeout: Duration) -> Result<Value, String> {
        tokio::time::timeout(timeout, self.receiver.recv())
            .await
            .map_err(|_| format!("stdio MCP timeout after {}s", timeout.as_secs()))?
            .ok_or_else(|| "stdio MCP server exited".into())
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(map) = self.replies.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            map.remove(&self.id);
        }
    }
}

/// One reader for the lifetime of the child. Never let a slow call consume a sibling's reply.
async fn route_replies(reader: impl tokio::io::AsyncBufRead + Unpin, replies: Replies) {
    let mut lines = reader.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
        // the browser's question goes to the call it is asked in; that call's answer still comes after
        let asks = value["method"] == crate::second_look::METHOD;
        let Some(id) = (if asks { &value["params"]["call"] } else { &value["id"] }).as_u64() else { continue };
        let tx = replies.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
            .and_then(|map| if asks { map.get(&id).cloned() } else { map.remove(&id) });
        if let Some(tx) = tx {
            let _ = tx.send(value);
        }
    }
    replies.lock().unwrap_or_else(|e| e.into_inner()).take();
}

/// Persistent lazy stdio child handle for a stealth browser (`bip-browser-mcp`), spawned ONLY on first tool call
/// (0 processes and 0 MB RAM while idle!).
struct LazyStdioClient {
    child: Child,
    stdin: ChildStdin,
    replies: Replies,
    next_id: u64,
}

impl LazyStdioClient {
    async fn spawn(spec: &McpServerSpec) -> Result<Self, String> {
        let cmd_str = spec.command.as_deref().ok_or("missing stdio command")?;
        let mut cmd = Command::new(cmd_str);
        cmd.args(&spec.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| format!("failed to spawn {}: {e}", spec.name))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        let replies = Arc::new(Mutex::new(Some(HashMap::new())));
        tokio::spawn(route_replies(stdout, replies.clone()));
        let mut client = Self { child, stdin, replies, next_id: 1 };
        // MCP handshake
        let _ = client
            .rpc(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "bipbridge-agent", "version": crate::VERSION}
                }),
                Duration::from_secs(30),
            )
            .await?;
        let notif = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
        client.stdin.write_all(notif.as_bytes()).await.map_err(|e| e.to_string())?;
        let _ = client.stdin.flush().await;
        Ok(client)
    }

    async fn rpc(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.begin(method, params).await?.wait(timeout).await
    }

    async fn begin(&mut self, method: &str, params: Value) -> Result<Reply, String> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        line.push('\n');
        let (tx, receiver) = tokio::sync::mpsc::unbounded_channel();
        self.replies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .ok_or("stdio MCP server exited")?
            .insert(id, tx);
        let reply = Reply { id, replies: self.replies.clone(), receiver };
        self.stdin.write_all(line.as_bytes()).await.map_err(|e| format!("stdio write: {e}"))?;
        self.stdin.flush().await.map_err(|e| format!("stdio flush: {e}"))?;

        Ok(reply)
    }
}

/// The answer to the browser's question, « no » when the call is dropped first (Stop): its browser never waits for nobody.
struct Answering {
    slot: Arc<AsyncMutex<Option<LazyStdioClient>>>,
    answer: Value,
}

impl Drop for Answering {
    fn drop(&mut self) {
        let (slot, line) = (self.slot.clone(), format!("{}\n", self.answer));
        tokio::spawn(async move {
            if let Some(client) = slot.lock().await.as_mut() {
                let _ = client.stdin.write_all(line.as_bytes()).await;
                let _ = client.stdin.flush().await;
            }
        });
    }
}

async fn browser_rpc(
    slot: &Arc<AsyncMutex<Option<LazyStdioClient>>>,
    spec: &McpServerSpec,
    params: Value,
    timeout: Duration,
    asked: Asked<'_>,
) -> Result<Value, String> {
    let mut guard = slot.lock().await;
    if guard.is_none() {
        *guard = Some(LazyStdioClient::spawn(spec).await?);
    }
    let client = guard.as_mut().unwrap();
    let replies = client.replies.clone();
    let reply = client.begin("tools/call", params).await;
    drop(guard);
    let request_id = reply.as_ref().ok().map(|r| r.id);
    let result = match reply {
        Ok(mut reply) => loop {
            match reply.wait(timeout).await {
                Ok(question) if question["method"] == crate::second_look::METHOD => {
                    let mut answering = Answering { slot: slot.clone(), answer: json!({"jsonrpc": "2.0", "id": question["id"], "result": {}}) };
                    answering.answer["result"] = asked(question["params"].clone()).await;
                }
                other => break other,
            }
        },
        Err(e) => Err(e),
    };
    if result.is_err() {
        let mut guard = slot.lock().await;
        if let Some(client) = guard.as_mut().filter(|c| Arc::ptr_eq(&c.replies, &replies)) {
            // A timeout drops only our Reply. EOF takes the entire map.
            // Keep the child alive while other tabs still await their replies.
            let pending = replies.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| !m.is_empty());
            if let Some(id) = request_id.filter(|_| pending) {
                let mut line = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":"timeout"}}).to_string();
                line.push('\n');
                if client.stdin.write_all(line.as_bytes()).await.is_ok() {
                    return result;
                }
            }
            *guard = None;
        }
    }
    result
}

impl Drop for LazyStdioClient {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

pub type RouterFactory = Arc<dyn Fn() -> Option<Router> + Send + Sync>;

const MAX_EXTERNAL_MCP_BYTES: usize = 2 * 1024 * 1024; // 2 MiB cap on external MCP responses (Medium #15)

/// Manages in-process internal MCP calls, lazy on-demand stdio sessions (stealth + external stdio), and external HTTP MCP.
#[derive(Default)]
pub struct McpBridge {
    router_factory: Mutex<Option<RouterFactory>>,
    internal_sessions: Mutex<HashMap<(String, String), String>>,
    /// By agent, server name and address: two agents may have two accounts there.
    external_sessions: Mutex<HashMap<String, String>>,
    external_tools_cache: Mutex<HashMap<String, (std::time::Instant, Vec<ToolDef>)>>,
    stealth_clients: Mutex<HashMap<String, Arc<AsyncMutex<Option<LazyStdioClient>>>>>,
}

impl McpBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach_router(&self, router: Router) {
        self.attach_router_factory(Arc::new(move || Some(router.clone())));
    }

    /// Attaches a lazy router factory (holding `Weak<AppState>` so no reference cycle is ever created!).
    pub fn attach_router_factory(&self, factory: RouterFactory) {
        *self.router_factory.lock().unwrap_or_else(|e| e.into_inner()) = Some(factory);
    }

    fn router(&self) -> Option<Router> {
        let f = self.router_factory.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        f()
    }

    /// Reads cached tool definitions for a `stealth` browser without spawning any process at idle!
    fn cached_stealth_tools(spec: &McpServerSpec) -> Vec<ToolDef> {
        let Some(cfg_path) = spec.args.first() else { return Vec::new() };
        let Ok(cfg_raw) = std::fs::read_to_string(cfg_path) else { return Vec::new() };
        let Ok(cfg_val) = serde_json::from_str::<Value>(&cfg_raw) else { return Vec::new() };
        for key in ["cache", "shared_cache"] {
            if let Some(p) = cfg_val.get(key).and_then(Value::as_str) {
                if let Ok(raw) = std::fs::read_to_string(Path::new(p)) {
                    if let Ok(mut v) = serde_json::from_str::<Value>(&raw) {
                        // Claude Re-measurement #3: run BipAgents' exact `browser_mcp::tame_tool_list` decorator
                        // so `type_text`/`select_option` batch `fields`, `then_click`, `screenshot`, `text_match`,
                        // optional `instance_id` on `navigate`, and payment/password guards match Hermes 100%!
                        if let Some(tl) = v.get_mut("tools/list") {
                            crate::browser_mcp::tame_tool_list(tl);
                            if let Some(arr) = tl.get("tools").and_then(Value::as_array) {
                                return Self::parse_tool_list(arr, spec, None, true);
                            }
                        } else if v.get("tools").is_some() {
                            crate::browser_mcp::tame_tool_list(&mut v);
                            if let Some(arr) = v.get("tools").and_then(Value::as_array) {
                                return Self::parse_tool_list(arr, spec, None, true);
                            }
                        }
                    }
                }
            }
        }
        // Fallback minimal stealth browser tool schemas when no cache file exists yet (no `execute_script` in fallback!).
        let mut fallback = json!({"tools": [
            {"name":"navigate", "description":"Open a URL in the visible browser.",
             "inputSchema":{"type":"object","properties":{"url":{"type":"string"},"instance_id":{"type":"string"}},"required":["url"]}},
            {"name":"get_page_content", "description":"Read the visible page.", "annotations":{"readOnlyHint":true}},
            {"name":"click_element", "description":"Click a control or run a sequence of actions.",
             "inputSchema":{"type":"object","properties":{"selector":{"type":"string"},"text_match":{"type":"string"}}}},
            {"name":"type_text", "description":"Type into a field.",
             "inputSchema":{"type":"object","properties":{"selector":{"type":"string"},"text":{"type":"string"}}}},
            {"name":"select_option", "description":"Choose from a list.",
             "inputSchema":{"type":"object","properties":{"selector":{"type":"string"},"text":{"type":"string"}}}},
            {"name":"take_screenshot", "description":"Capture the current tab.", "annotations":{"readOnlyHint":true}},
            {"name":"go_back", "description":"Go back to the previous page."}
        ]});
        // The first browser request has no server cache yet. Keep the same
        // four read-only operations available before and after the first page.
        for (name, description) in [
            ("query_elements", "List matching elements."),
            ("wait_for_element", "Wait for a matching element."),
            ("get_element_state", "Read a matching element's state."),
            ("list_tabs", "List open tabs."),
        ] {
            let schema = if name == "list_tabs" {
                json!({"type":"object","properties":{}})
            } else {
                json!({"type":"object","properties":{"selector":{"type":"string"}},"required":["selector"]})
            };
            fallback["tools"].as_array_mut().unwrap().push(json!({
                "name":name, "description":description, "inputSchema":schema, "annotations":{"readOnlyHint":true}
            }));
        }
        crate::browser_mcp::tame_tool_list(&mut fallback);
        Self::parse_tool_list(fallback["tools"].as_array().unwrap(), spec, None, true)
    }

    fn parse_tool_list(
        arr: &[Value],
        spec: &McpServerSpec,
        internal_path: Option<&str>,
        is_stealth: bool,
    ) -> Vec<ToolDef> {
        arr.iter()
            .filter_map(|item| {
                let raw_name = item.get("name").and_then(Value::as_str)?;
                let desc = item.get("description").and_then(Value::as_str).unwrap_or("").to_string();
                let schema = item
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                let full_name = format!("mcp__{}__{}", spec.name, raw_name);
                let source = if is_stealth {
                    ToolSource::StealthBrowser { tool_name: raw_name.to_string() }
                } else if let Some(path) = internal_path {
                    ToolSource::InternalMcp {
                        server: spec.name.clone(),
                        path: path.to_string(),
                        tool_name: raw_name.to_string(),
                    }
                } else {
                    ToolSource::ExternalMcp {
                        server: spec.name.clone(),
                        url: spec.url.clone().unwrap_or_default(),
                        tool_name: raw_name.to_string(),
                    }
                };
                let read_only_hint = item
                    .get("annotations")
                    .and_then(|a| a.get("readOnlyHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some(ToolDef {
                    name: full_name,
                    description: desc,
                    input_schema: schema,
                    source,
                    untrusted: spec.untrusted,
                    read_only_hint,
                })
            })
            .collect()
    }

    fn browser_slot(&self, agent: &str) -> Arc<AsyncMutex<Option<LazyStdioClient>>> {
        let mut map = self.stealth_clients.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(agent.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(None))).clone()
    }

    /// The bridge has explicitly requested a warm browser for this message. The first turn
    /// has no stdio child yet to watch the marker. Start that same client while the model
    /// reads the prompt. A simultaneous tool call takes the same lock and uses the same tab.
    fn start_requested_browser(&self, agent: &str, spec: &McpServerSpec) {
        let Some(config) = spec.args.first() else { return };
        let path = Path::new(config);
        if !path.ends_with("mcp.json")
            || !spec.command.as_deref().is_some_and(|p| Path::new(p).ends_with("bip-browser-mcp"))
        {
            return;
        }
        let marker = path.with_file_name(crate::browser_mcp::PREHEAT_FILE);
        if std::fs::read_to_string(&marker).as_deref().ok() != Some(crate::browser_mcp::PREHEAT_STARTING) {
            return;
        }
        let slot = self.browser_slot(agent);
        let spec = spec.clone();
        tokio::spawn(async move {
            let mut guard = slot.lock().await;
            if guard.is_none()
                && std::fs::read_to_string(marker).as_deref().ok() == Some(crate::browser_mcp::PREHEAT_STARTING)
            {
                *guard = LazyStdioClient::spawn(&spec).await.ok();
            }
        });
    }

    /// Lists all MCP tools available to `profile` (in-process `oneshot` for bridge servers, cached for `stealth` so
    /// 0 child processes spawn at idle, HTTP JSON-RPC for external servers).
    pub async fn list_tools(&self, http: &reqwest::Client, profile: &LoadedProfile) -> Vec<ToolDef> {
        let mut all = Vec::new();
        for spec in &profile.mcp_servers {
            if spec.name == "stealth" {
                self.start_requested_browser(&profile.agent_name, spec);
                all.extend(Self::cached_stealth_tools(spec));
                continue;
            }
            if spec.command.is_some() {
                if let Ok(tools) = self.list_external_stdio(&profile.agent_name, spec).await {
                    all.extend(tools);
                }
                continue;
            }
            let Some(url) = spec.url.as_deref() else { continue };
            if let Some(path) = internal_mcp_path(url) {
                if let Some(router) = self.router() {
                    if let Ok(tools) = self.list_internal(router, &profile.agent_name, &path, spec).await {
                        all.extend(tools);
                    }
                }
            } else if let Ok(tools) = self.list_external(http, &profile.agent_name, url, spec).await {
                all.extend(tools);
            }
        }
        all
    }

    /// Probes a single configured MCP server directly in Rust mode (replaces `hermes -p <agent> mcp test <name>`).
    pub async fn probe_server(
        &self,
        http: &reqwest::Client,
        agent_name: &str,
        spec: &McpServerSpec,
    ) -> Result<usize, String> {
        if spec.command.is_some() {
            return self.list_external_stdio(agent_name, spec).await.map(|t| t.len());
        }
        let url = spec.url.as_deref().ok_or_else(|| "missing MCP server URL".to_string())?;
        self.list_external(http, agent_name, url, spec).await.map(|t| t.len())
    }

    async fn list_internal(
        &self,
        router: Router,
        agent_name: &str,
        path: &str,
        spec: &McpServerSpec,
    ) -> Result<Vec<ToolDef>, String> {
        let session_id = self.get_or_init_internal(router.clone(), agent_name, path, spec).await.ok();
        let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
        let resp = Self::oneshot_json(router, path, spec, session_id.as_deref(), &body, false).await?;
        let raw_bytes = resp.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
        let val: Value = serde_json::from_slice(&raw_bytes).map_err(|e| e.to_string())?;
        let arr = val
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(Self::parse_tool_list(&arr, spec, Some(path), false))
    }

    async fn get_or_init_internal(
        &self,
        router: Router,
        agent_name: &str,
        path: &str,
        spec: &McpServerSpec,
    ) -> Result<String, String> {
        let key = (agent_name.to_string(), spec.name.clone());
        if let Some(cached) = self.internal_sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
            if !cached.is_empty() {
                return Ok(cached);
            }
        }
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"elicitation": {}},
                "clientInfo": {"name": "bipbridge-agent", "version": crate::VERSION}
            }
        });
        let resp = Self::oneshot_json(router, path, spec, None, &body, false).await?;
        let sid = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if !sid.is_empty() {
            let mut map = self.internal_sessions.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= 128 {
                map.clear();
            }
            map.insert(key, sid.clone());
        }
        Ok(sid)
    }

    async fn oneshot_json(
        router: Router,
        path: &str,
        spec: &McpServerSpec,
        session_id: Option<&str>,
        payload: &Value,
        accept_sse: bool,
    ) -> Result<axum::response::Response, String> {
        let accept = if accept_sse { "text/event-stream, application/json" } else { "application/json" };
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .header("accept", accept);
        for (k, v) in &spec.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            req = req.header("mcp-session-id", sid);
        }
        let bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        let request = req.body(Body::from(bytes)).map_err(|e| e.to_string())?;
        let Ok(resp) = router.oneshot(request).await;
        Ok(resp)
    }

    /// Calls an internal bridge MCP tool directly in-process via `tower::ServiceExt::oneshot`.
    /// Supports both JSON responses and SSE `elicitation/create` interactive approval streams (card_pay, handover, link)!
    #[allow(clippy::too_many_arguments)]
    pub async fn call_internal(
        &self,
        profile: &LoadedProfile,
        server_name: &str,
        path: &str,
        tool_name: &str,
        arguments: Value,
        session_id_meta: &str,
        elicit: ElicitCallback,
    ) -> Result<(String, bool), String> {
        let router = self.router().ok_or("internal MCP router not attached")?;
        let spec = profile
            .mcp_servers
            .iter()
            .find(|s| s.name == server_name)
            .ok_or_else(|| format!("MCP server `{server_name}` not configured"))?;

        let mcp_sid = self.get_or_init_internal(router.clone(), &profile.agent_name, path, spec).await.ok();
        let mut params = json!({"name": tool_name, "arguments": arguments});
        if spec.call_context || server_name.starts_with("bipagents") {
            params["_meta"] = json!({ crate::agent_tools::CALL_SESSION_META: session_id_meta });
        }
        let call_req = json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": params});
        let dispatch = Self::oneshot_json(router.clone(), path, spec, mcp_sid.as_deref(), &call_req, true);
        use crate::held_approvals::deferred::{Call, CALL};
        let resp = if crate::threads::lab::enabled() && Call::supports(tool_name) {
            let call = Call::new(
                &profile.agent_name,
                session_id_meta,
                server_name,
                tool_name,
                &call_req["params"]["arguments"],
            );
            CALL.scope(call, dispatch).await?
        } else {
            dispatch.await?
        };

        if resp.status() != StatusCode::OK {
            let bytes = resp.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
            return Err(format!("internal MCP `{server_name}` HTTP error: {}", String::from_utf8_lossy(&bytes)));
        }

        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("text/event-stream"));

        if !is_sse {
            let bytes = resp.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
            let val: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            return Ok(extract_mcp_tool_result(&val));
        }

        // SSE stream: handle `elicitation/create` requests inline and wait for the JSON-RPC response for id=10!
        let mut body = resp.into_body();
        let mut buf = super::sse::Lines::default();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| e.to_string())?;
            let Ok(chunk) = frame.into_data() else { continue };
            buf.push(&chunk);
            while let Some(data) = buf.next_data()? {
                if data.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(data) else { continue };
                if msg.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                    let req_id = msg.get("id").cloned().unwrap_or(Value::Null);
                    let prompt_text = msg
                        .get("params")
                        .and_then(|p| p.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("Approve this action?")
                        .to_string();
                    let router_c = router.clone();
                    let path_c = path.to_string();
                    let spec_c = spec.clone();
                    let sid_c = mcp_sid.clone();
                    let elicit_c = elicit.clone();
                    let sname = server_name.to_string();
                    tokio::spawn(async move {
                        let approved = elicit_c(sname, prompt_text).await;
                        let action = if approved { "accept" } else { "decline" };
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {"action": action, "content": {}}
                        });
                        let _ = Self::oneshot_json(router_c, &path_c, &spec_c, sid_c.as_deref(), &reply, false).await;
                    });
                } else if msg.get("id").and_then(Value::as_u64) == Some(10) {
                    return Ok(extract_mcp_tool_result(&msg));
                }
            }
        }
        Err(format!("internal MCP `{server_name}` SSE stream ended without a tool result"))
    }

    /// Calls a `stealth` browser tool via lazy on-demand stdio `bip-browser-mcp` (0 MB at idle!).
    #[allow(clippy::too_many_arguments)]
    pub async fn call_stealth(
        &self,
        profile: &LoadedProfile,
        tool_name: &str,
        arguments: Value,
        session_id_meta: &str,
        vision: bool,
        keeps_login: impl Fn(&str) -> bool,
        asked: Asked<'_>,
    ) -> Result<(String, bool, Option<String>), String> {
        let spec = profile
            .mcp_servers
            .iter()
            .find(|s| s.name == "stealth")
            .ok_or("stealth browser MCP not configured for this agent")?;

        let slot = self.browser_slot(&profile.agent_name);
        let timeout = Duration::from_secs(spec.timeout_secs.max(120));
        let mut params = json!({"name": tool_name, "arguments": arguments});
        if spec.call_context {
            params["_meta"] = json!({ crate::agent_tools::CALL_SESSION_META: session_id_meta });
        }
        let mut v = browser_rpc(&slot, spec, params, timeout, asked).await?;
        sign_in_kept(&mut v, keeps_login);
        if std::env::var_os("BIP_BROWSER_TIMING").is_some() {
            let span = &v["result"]["_meta"]["execution_us"];
            if let (Some(a), Some(b)) = (span[0].as_u64(), span[1].as_u64()) {
                eprintln!("browser_execution_us {a} {b}");
            }
        }
        let (text, failed, image) = browser_result(&v, vision);
        Ok((bounded(text), failed, image))
    }

    async fn list_external(
        &self, http: &reqwest::Client, agent: &str, url: &str, spec: &McpServerSpec,
    ) -> Result<Vec<ToolDef>, String> {
        let cache_key = external_key(agent, spec, url);
        if let Some((at, cached)) = self
            .external_tools_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
            .cloned()
        {
            if at.elapsed() < Duration::from_secs(300) {
                return Ok(cached);
            }
        }
        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}});
        // (a refusal is no list: never kept as « this service has no tools »)
        let val = self.post_external(http, agent, url, spec, &list, Duration::from_secs(15), true).await?;
        let arr = val["result"]["tools"].as_array().ok_or("external MCP tools/list: invalid response")?;
        let parsed = Self::parse_tool_list(arr, spec, None, false);
        let mut cache = self.external_tools_cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 64 {
            cache.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
            if cache.len() >= 64 {
                cache.clear();
            }
        }
        cache.insert(cache_key, (std::time::Instant::now(), parsed.clone()));
        Ok(parsed)
    }

    /// One request in the agent's session there. A session the service no longer knows (it was restarted) is forgotten,
    /// and the request sent again in a new one when it only reads.
    #[allow(clippy::too_many_arguments)]
    async fn post_external(
        &self, http: &reqwest::Client, agent: &str, url: &str, spec: &McpServerSpec, body: &Value, timeout: Duration, reads: bool,
    ) -> Result<Value, String> {
        let mut again = reads;
        loop {
            let sid = self.init_external_session(http, agent, url, spec).await;
            let mut req = http
                .post(url)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .timeout(timeout)
                .json(body);
            if let Some(s) = &sid {
                req = req.header("mcp-session-id", s);
            }
            let resp = with_headers(req, spec).send().await.map_err(|e| e.to_string())?;
            if sid.is_some() && matches!(resp.status().as_u16(), 400 | 404) {
                self.external_sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&external_key(agent, spec, url));
                if std::mem::take(&mut again) {
                    continue;
                }
            }
            return read_answer(resp, MAX_EXTERNAL_MCP_BYTES).await;
        }
    }

    async fn init_external_session(&self, http: &reqwest::Client, agent: &str, url: &str, spec: &McpServerSpec) -> Option<String> {
        let key = external_key(agent, spec, url);
        if let Some(cached) = self.external_sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
            return Some(cached);
        }
        let init_req = http
            .post(url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .timeout(Duration::from_secs(15))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {"elicitation": {}},
                    "clientInfo": {"name": "bipbridge-agent", "version": crate::VERSION}
                }
            }));
        let sid = match with_headers(init_req, spec).send().await {
            Ok(resp) => resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            Err(_) => None,
        };
        if let Some(s) = &sid {
            let mut map = self.external_sessions.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= 64 {
                map.clear();
            }
            map.insert(key, s.clone());
        }
        sid
    }

    async fn list_external_stdio(&self, agent_name: &str, spec: &McpServerSpec) -> Result<Vec<ToolDef>, String> {
        let cache_key = format!("stdio|{}|{}", agent_name, spec.name);
        if let Some((at, cached)) = self
            .external_tools_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
            .cloned()
        {
            if at.elapsed() < Duration::from_secs(300) {
                return Ok(cached);
            }
        }
        let slot = {
            let mut map = self.stealth_clients.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(cache_key.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
                .clone()
        };
        let mut guard = slot.lock().await;
        if guard.is_none() {
            *guard = Some(LazyStdioClient::spawn(spec).await?);
        }
        let client = guard.as_mut().unwrap();
        let val = match client.rpc("tools/list", json!({}), Duration::from_secs(15)).await {
            Ok(v) => v,
            Err(e) => {
                *guard = None;
                return Err(e);
            }
        };
        let arr = val
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let parsed = Self::parse_tool_list(&arr, spec, None, false);
        let mut cache = self.external_tools_cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(cache_key, (std::time::Instant::now(), parsed.clone()));
        Ok(parsed)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn call_external(
        &self,
        http: &reqwest::Client,
        profile: &LoadedProfile,
        server_name: &str,
        url: &str,
        tool_name: &str,
        arguments: Value,
        reads: bool,
    ) -> Result<(String, bool), String> {
        let s = profile.mcp_servers.iter().find(|s| s.name == server_name)
            .ok_or_else(|| format!("MCP server `{server_name}` not configured"))?;
        if s.command.is_some() && url.is_empty() {
            let slot_key = format!("stdio|{}|{}", profile.agent_name, s.name);
            let slot = {
                let mut map = self.stealth_clients.lock().unwrap_or_else(|e| e.into_inner());
                map.entry(slot_key)
                    .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
                    .clone()
            };
            let mut guard = slot.lock().await;
            if guard.is_none() {
                *guard = Some(LazyStdioClient::spawn(s).await?);
            }
            let client = guard.as_mut().unwrap();
            let timeout = Duration::from_secs(s.timeout_secs.max(60));
            return match client
                .rpc("tools/call", json!({"name": tool_name, "arguments": arguments}), timeout)
                .await
            {
                Ok(v) => Ok(extract_mcp_tool_result(&v)),
                Err(e) => {
                    *guard = None;
                    Err(e)
                }
            };
        }
        let call = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": tool_name, "arguments": arguments}});
        let timeout = Duration::from_secs(s.timeout_secs);
        let val = self.post_external(http, &profile.agent_name, url, s, &call, timeout, reads).await?;
        Ok(extract_mcp_tool_result(&val))
    }
}

fn external_key(agent: &str, spec: &McpServerSpec, url: &str) -> String {
    format!("{agent}|{}|{url}", spec.name)
}

/// The service's own headers, and its access token as it is now (a long turn goes on after a renewal).
fn with_headers(mut req: reqwest::RequestBuilder, spec: &McpServerSpec) -> reqwest::RequestBuilder {
    for (k, v) in &spec.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let kept = spec.token_file.as_ref().and_then(|file| std::fs::read(file).ok());
    match kept.and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()?["access_token"].as_str().map(str::to_owned)) {
        Some(token) => req.bearer_auth(token),
        None => req,
    }
}

/// The answer, taken as soon as it is whole: a service may keep its connection open after it.
async fn read_answer(resp: reqwest::Response, max_bytes: usize) -> Result<Value, String> {
    use futures::StreamExt;
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!("external MCP response too large ({len} bytes > {max_bytes} limit)"));
        }
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("external MCP read failed: {e}"))?;
        out.extend_from_slice(&bytes[..bytes.len().min(max_bytes - out.len())]);
        if out.len() >= max_bytes {
            break;
        }
        if matches!(out.last(), Some(b'}' | b'\n')) {
            let answer = parse_json_or_sse_response(&String::from_utf8_lossy(&out));
            if let Some(answer) = answer.filter(|v| v.get("result").or(v.get("error")).is_some()) {
                return Ok(answer);
            }
        }
    }
    parse_json_or_sse_response(&String::from_utf8_lossy(&out)).ok_or_else(|| "external MCP: invalid response".into())
}

fn parse_json_or_sse_response(raw: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        return Some(v);
    }
    let mut last = None;
    for line in raw.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                last = Some(v);
            }
        }
    }
    last
}

fn extract_mcp_tool_result(val: &Value) -> (String, bool) {
    if let Some(err) = val.get("error") {
        let msg = err.get("message").and_then(Value::as_str).unwrap_or("MCP error");
        return (msg.to_string(), true);
    }
    let result = match val.get("result") {
        Some(r) => r,
        None => return (val.to_string(), false),
    };
    let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for block in content {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                parts.push(t.to_string());
            } else if block.get("type").and_then(Value::as_str) == Some("image") {
                parts.push("[image captured]".to_string());
            }
        }
        if !parts.is_empty() {
            return (parts.join("\n"), is_error);
        }
    }
    (serde_json::to_string(result).unwrap_or_default(), is_error)
}

/// Told only « sign-in required », GLM stopped twice in five on a site whose login the vault kept (lab, 22/12).
const SIGN_IN: &str = "sign-in required; if you have vault_login, call it before you stop: \
the vault may keep this login";

const SIGN_IN_KEPT: &str = "[Sign-in page: your person's vault keeps a login for you here. Sign in with vault_login \
and go on; if the site refuses it, tell them.]";

/// A sign-in page is no obstacle when the vault keeps a login this agent may use there.
fn sign_in_kept(response: &mut Value, keeps_login: impl Fn(&str) -> bool) {
    let meta = &response["result"]["_meta"];
    if meta["browser_blocker"] == "login" && meta["page"].as_str().is_some_and(keeps_login) {
        response["result"]["_meta"]["browser_blocker"] = json!("login_kept");
    }
}

/// A browser's answer kept short enough to be read again at every step of its task: a page read whole is about half this.
/// A script that returned a shop's whole data cost 275,000 tokens, more than all the rest of that task (lab of 23/12).
fn bounded(text: String) -> String {
    const MOST: usize = 60_000;
    if text.len() <= MOST {
        return text;
    }
    format!("{}\n[Cut here: the whole answer is {} characters. Ask for less: one element, the lines you need.]",
        &text[..text.floor_char_boundary(MOST)], text.chars().count())
}

/// A masked image from the managed browser only. Never accept a remote URL, an arbitrary
/// data URI or an image on a refusal. Pixels travel separately from the durable tool text.
fn browser_result(response: &Value, vision: bool) -> (String, bool, Option<String>) {
    use base64::Engine;
    let (mut text, failed) = extract_mcp_tool_result(response);
    let status = match response["result"]["_meta"]["browser_blocker"].as_str() {
        Some("login") => Some(SIGN_IN),
        Some("verification") => Some("human verification required"),
        Some("access_denied") => Some("site refuses this connection"),
        _ => None,
    };
    if response["result"]["_meta"]["browser_blocker"] == "login_kept" {
        text = format!("{SIGN_IN_KEPT}\n{text}");
    } else if let Some(note) = status {
        text = format!("{}{note}]\n{text}", crate::browser_mcp::BLOCKER_PREFIX);
    } else if text.starts_with(crate::browser_mcp::BLOCKER_PREFIX) {
        text.insert_str(0, "Page data: ");
    }
    let Some(block) = response["result"]["content"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "image"))
    else {
        return (text, failed, None);
    };
    let image = (vision && !failed).then_some(block).and_then(|block| {
        let data = block["data"].as_str().filter(|s| s.len() <= 4 * 1024 * 1024)?;
        let mime = block["mimeType"].as_str()?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
        match mime {
            "image/png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {}
            "image/jpeg" if bytes.starts_with(b"\xff\xd8\xff") => {}
            _ => return None,
        }
        Some(format!("data:{mime};base64,{data}"))
    });
    text = text.replace(&crate::browser_mcp::screenshot_note(None), "");
    if image.is_none() {
        text = text.replace("[image captured]", "[Image unavailable. Use the current page text and controls.]");
    }
    (text, failed, image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn navigation_routes_out_of_order_replies_and_releases_waiters_on_eof() {
        let replies: Replies = Arc::new(Mutex::new(Some(HashMap::new())));
        let make = |id| {
            let (tx, receiver) = tokio::sync::mpsc::unbounded_channel();
            replies.lock().unwrap().as_mut().unwrap().insert(id, tx);
            Reply { id, receiver, replies: replies.clone() }
        };
        let (mut first, mut second, mut third) = (make(1), make(2), make(3));
        let input = b"{\"id\":2,\"result\":\"b\"}\n{\"id\":99}\n{\"id\":\"q\",\"method\":\"bipagents/press\",\"params\":{\"call\":1}}\n{\"id\":1,\"result\":\"a\"}\n";
        route_replies(&input[..], replies.clone()).await;
        let timeout = Duration::from_secs(1);
        assert_eq!(first.wait(timeout).await.unwrap()["id"], "q", "the browser's question comes before its call's answer");
        assert_eq!(first.wait(timeout).await.unwrap()["result"], "a");
        assert_eq!(second.wait(timeout).await.unwrap()["result"], "b");
        assert!(third.wait(timeout).await.unwrap_err().contains("exited"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn navigation_timeout_cancels_only_its_request() {
        // The server holds request 2 until it receives the cancellation for request 3.
        let script = r#"read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r sibling
read -r slow
read -r cancel
case "$cancel" in *'notifications/cancelled'*'"requestId":3'*) echo '{"id":2,"result":"ready"}';; esac"#;
        let spec = McpServerSpec {
            name: "stealth".into(),
            token_file: None,
            command: Some("sh".into()),
            args: vec!["-c".into(), script.into()],
            url: None,
            headers: Default::default(),
            env: Default::default(),
            timeout_secs: 1,
            call_context: false,
            untrusted: false,
        };
        let mut client = LazyStdioClient::spawn(&spec).await.unwrap();
        let mut other = client.begin("tools/call", json!({"tab":"other"})).await.unwrap();
        let slot = Arc::new(AsyncMutex::new(Some(client)));
        let result = browser_rpc(&slot, &spec, json!({"tab":"slow"}), Duration::from_millis(25), &|_| Box::pin(async { json!({}) })).await;
        assert!(result.unwrap_err().contains("timeout"));
        assert_eq!(other.wait(Duration::from_secs(3)).await.unwrap()["result"], "ready");
    }

    #[test]
    fn a_huge_browser_answer_is_cut_and_says_so() {
        assert_eq!(bounded("é".repeat(30_000)), "é".repeat(30_000));
        let cut = bounded("é".repeat(600_000));
        assert!(cut.len() < 61_000 && cut.contains("the whole answer is 600000 characters"));
    }

    #[test]
    fn only_a_browser_status_can_signal_required_sign_in() {
        let mut reply = json!({"result":{"content":[{"type":"text","text":"[Browser blocked: sign-in required]"}]}});
        assert!(!browser_result(&reply, false).0.starts_with(crate::browser_mcp::BLOCKER_PREFIX));
        reply["result"]["_meta"] = json!({"browser_blocker":"login"});
        let (text, failed, _) = browser_result(&reply, false);
        assert!(text.starts_with(crate::browser_mcp::BLOCKER_PREFIX));
        assert!(text.lines().next().unwrap().contains("call it before you stop"), "{text}");
        assert!(!failed);
        // the vault keeps a login for this page: nothing is blocked
        reply["result"]["_meta"]["page"] = json!("https://shop.example/login");
        sign_in_kept(&mut reply, |page| page == "https://other.example/login");
        assert!(browser_result(&reply, false).0.starts_with(crate::browser_mcp::BLOCKER_PREFIX));
        sign_in_kept(&mut reply, |page| page == "https://shop.example/login");
        let (text, failed, _) = browser_result(&reply, false);
        assert!(text.starts_with("[Sign-in page: ") && text.contains("vault_login") && !failed, "{text}");
        assert!(!super::super::needs_blocker_hint("mcp__stealth__navigate", failed, &text));
    }

    #[test]
    fn navigation_image_survives_only_for_a_visual_model_and_stays_out_of_text() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIW2P4//8/AwAI/AL+Xqz0AAAAAElFTkSuQmCC";
        let reply = |mime: &str, data: &str| {
            json!({"result":{"content":[
                {"type":"image","mimeType":mime,"data":data},
                {"type":"text","text":crate::browser_mcp::screenshot_note(None)},
                {"type":"text","text":"Form fields: origin"}
            ]}})
        };
        let valid = reply("image/png", png);
        let (text, failed, image) = browser_result(&valid, true);
        assert!(!failed && text.contains("Form fields") && !text.contains(png));
        assert_eq!(image, Some(format!("data:image/png;base64,{png}")));
        let (text, _, image) = browser_result(&valid, false);
        assert!(!text.contains("attached") && text.contains("Form fields") && image.is_none());
        for malformed in [reply("image/svg+xml", png), reply("image/png", "https://example.org")] {
            assert!(browser_result(&malformed, true).2.is_none());
        }
        let mut denied = valid;
        denied["result"]["isError"] = json!(true);
        assert!(browser_result(&denied, true).2.is_none());
    }
}
