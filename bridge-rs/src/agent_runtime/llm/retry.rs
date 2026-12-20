//! The launch window bounds new transport attempts only. Once the first stream
//! bytes arrive the adapter owns the stream and decides whether replay is safe.
use super::{CallOptions, LlmResponse, StreamInterrupt, StreamInterruptHandle};
use futures::{stream, StreamExt};
use rand::Rng;
use reqwest::{header::RETRY_AFTER, RequestBuilder};
use serde_json::Value;
use std::time::{Duration, SystemTime};
use tokio::time::{sleep, timeout_at, Instant};

const BUDGET: Duration = Duration::from_secs(45);
const ATTEMPT: Duration = Duration::from_secs(30);
const MAX_ATTEMPTS: u32 = 3;
const MAX_WAIT: Duration = Duration::from_secs(10);

pub(super) enum Reply {
    Json(Value),
    Stream(stream::BoxStream<'static, Result<bytes::Bytes, reqwest::Error>>),
    Finished(LlmResponse),
}

fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let delay = match value.trim().parse::<u64>() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => httpdate::parse_http_date(value.trim()).ok()?.duration_since(now).unwrap_or_default(),
    };
    Some(delay.min(MAX_WAIT))
}

fn transient(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504 | 529)
}

// A proxy can wrap a permanent provider refusal in an otherwise retryable status.
fn permanent_reason(body: &str) -> Option<&'static str> {
    let text = body.to_ascii_lowercase().replace(['_', '-'], " ");
    [
        "content filter",
        "content policy",
        "data inspection failed",
        "insufficient quota",
        "insufficient credit",
        "insufficient balance",
        "insufficient funds",
        "credit balance is too low",
        "credit limit exceeded",
        "not enough credit",
        "payment required",
        "no credits left",
        "out of credit",
        "credits exhausted",
        "credit exhausted",
        "quota exceeded",
        "billing hard limit",
        "spend limit",
        "key limit",
        "limit source",
    ]
    .into_iter()
    .find(|marker| text.contains(marker))
}

// Only errors raised before any output may pause a background task. The run
// API transports its terminal error as a string, including for remote workers.
pub(crate) fn model_unavailable(error: &str) -> bool {
    if error.starts_with("model stream unavailable: ") {
        return true;
    }
    ["model ", "openai responses ", "anthropic "].iter().any(|prefix| {
        let Some(reason) = error.strip_prefix(prefix) else { return false };
        if let Some(detail) = reason.strip_prefix("request failed: ") {
            return !detail.starts_with("builder error") && !detail.starts_with("error following redirect");
        }
        let Some((code, body)) = reason.strip_prefix("HTTP ").and_then(|s| s.split_once(':')) else { return false };
        code.parse().is_ok_and(transient) && permanent_reason(body).is_none()
    })
}

// A routine must distinguish an unreachable model from a rejected request.
// Inspect transport diagnostics, never a tool's output or numbers quoted in a refusal.
pub(crate) fn routine_model_unavailable(error: &str) -> bool {
    let error = error.trim_start();
    let unavailable = |status| matches!(status, 408 | 502 | 503 | 504 | 529);
    for prefix in ["model HTTP ", "anthropic HTTP ", "openai responses HTTP ", "Error code: "] {
        if let Some(response) = error.strip_prefix(prefix) {
            let code = response.split([':', ' ']).next().and_then(|s| s.parse::<u16>().ok());
            return code.is_some_and(unavailable) && permanent_reason(response).is_none();
        }
    }
    if let Some(body) = error.strip_prefix("model stream unavailable: ") {
        // Older workers sent only the JSON excerpt. A cut-off excerpt alone
        // is no evidence of an outage: the adapter retries 429 and 500 too.
        let code = body
            .split_once(' ')
            .and_then(|(status, _)| status.parse::<u16>().ok())
            .or_else(|| serde_json::from_str::<Value>(body).ok().and_then(|e| stream_status(&e)));
        return code.map_or_else(|| overloaded(body), unavailable) && permanent_reason(body).is_none();
    }
    // reqwest hides the underlying connection error. Hermes also reports
    // some transport failures as a bare exception or a short diagnostic.
    static TRANSPORT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^(?:(?:model|anthropic|openai responses) request failed: ",
            r"(?:error sending request|dns error|tls handshake failed|connection (?:refused|reset|aborted)|",
            r"(?:operation |request |connection )?timed out|timeout)|",
            r"(?:model stream read failed|anthropic stream read error|responses stream read error|",
            r"(?:model|anthropic|openai responses) response read failed): ",
            r"(?:error decoding response body|operation timed out)|",
            r"(?:openai\.)?api(?:connection|timeout)error|(?:httpx\.)?(?:connecterror|connecttimeout|readtimeout)|",
            r"model (?:unreachable|timed out|server (?:is )?(?:stopped|down))|request timed out|",
            r"connection (?:refused|reset|aborted|timed out)|server disconnected)\b",
        ))
        .expect("valid transport pattern")
    });
    TRANSPORT.is_match(error)
}

fn filtered(body: &str) -> bool {
    // Don't infer a content filter from generic mentions of safety or a refused request.
    let lower = body.to_ascii_lowercase();
    lower.contains("content_policy_violation")
        || lower.contains("data_inspection_failed")
        || serde_json::from_str::<Value>(&lower).is_ok_and(|v| {
            let error = v.get("error").unwrap_or(&v);
            error["code"] == "content_filter" || error["type"] == "content_filter"
        })
}

pub(super) struct Failure {
    message: String,
    delay: Option<Duration>,
    pub(super) abandoned: bool,
    pub(super) mandatory_reasoning: bool,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, delay: None, abandoned: false, mandatory_reasoning: false }
    }
}

impl Failure {
    fn timeout(provider: &str) -> Self {
        Self {
            message: format!("{provider} request failed: operation timed out"),
            delay: Some(Duration::ZERO),
            abandoned: true,
            mandatory_reasoning: false,
        }
    }

    fn network(provider: &str, error: reqwest::Error) -> Self {
        if error.is_timeout() && !error.is_connect() {
            return Self::timeout(provider);
        }
        let retry = error.is_timeout()
            || error.is_connect()
            || error.is_body()
            || error.is_decode()
            || (error.is_request() && !error.is_redirect() && !error.is_builder());
        Self {
            message: format!("{provider} request failed: {error}"),
            delay: retry.then_some(Duration::ZERO),
            abandoned: false,
            mandatory_reasoning: false,
        }
    }
}

fn http_failure(provider: &str, status: u16, body: &str, delay: Option<Duration>) -> Failure {
    let refusal = permanent_reason(body);
    let mut snippet: String = body.chars().take(if provider == "model" { 500 } else { 400 }).collect();
    // A long upstream error may put its refusal beyond the diagnostic excerpt.
    // Keep that classification across the run API so a task never resumes it.
    if let Some(reason) = refusal.filter(|_| transient(status) && permanent_reason(&snippet).is_none()) {
        snippet = format!("{reason}: {snippet}");
    }
    Failure {
        message: format!("{provider} HTTP {status}: {snippet}"),
        delay: (transient(status) && refusal.is_none()).then_some(delay.unwrap_or_default()),
        abandoned: false,
        mandatory_reasoning: crate::model_route::mandatory_reasoning(status, body),
    }
}

async fn attempt(request: RequestBuilder, provider: &str, stream: bool) -> Result<Reply, Failure> {
    let network = |error| Failure::network(provider, error);
    let first_byte = Instant::now() + ATTEMPT;
    // Without streaming even the headers can take as long as generation. Keep
    // the request builder’s 180 s timeout across headers and the entire body.
    let mut response = if stream {
        timeout_at(first_byte, request.send()).await.map_err(|_| Failure::timeout(provider))?
    } else {
        request.send().await
    }
    .map_err(network)?;
    let status = response.status().as_u16();
    if !response.status().is_success() || (provider == "model" && status != 200) {
        let delay = response.headers().get(RETRY_AFTER).and_then(|h| retry_after(h.to_str().ok()?, SystemTime::now()));
        // A stalled error body must not turn a known 4xx into a retryable timeout.
        let body =
            timeout_at(Instant::now() + ATTEMPT, response.text()).await.ok().and_then(Result::ok).unwrap_or_default();
        if provider == "model" && (status == 400 || transient(status)) && filtered(&body) {
            return Ok(Reply::Finished(LlmResponse {
                finish_reason: Some("content_filter".into()),
                content_filtered: true,
                ..Default::default()
            }));
        }
        return Err(http_failure(provider, status, &body, delay));
    }
    // Some routers fall back to a complete JSON reply even when asked to stream.
    let json = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|s| s.starts_with("application/json"));
    let first = if stream {
        timeout_at(first_byte, response.chunk()).await.map_err(|_| Failure::timeout(provider))?.map_err(network)?
    } else {
        None
    };
    if stream && !json {
        return Ok(Reply::Stream(stream::iter(first.map(Ok)).chain(response.bytes_stream()).boxed()));
    }
    // A broken JSON body after successful headers is already a response.
    let bytes = response.bytes().await.map_err(|e| Failure {
        message: format!("{provider} response read failed: {e}"),
        delay: None,
        abandoned: e.is_timeout(),
        mandatory_reasoning: false,
    })?;
    let bytes = match first {
        Some(head) if bytes.is_empty() => head,
        Some(head) => [head, bytes].concat().into(),
        None => bytes,
    };
    let value =
        serde_json::from_slice::<Value>(&bytes).map_err(|error| format!("{provider} JSON decode failed: {error}"))?;
    check_stream_error(&value, true)?;
    Ok(Reply::Json(value))
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Initial,
    Backoff,
    Retry,
}

async fn interrupted(handle: Option<&StreamInterruptHandle>, phase: Phase) -> LlmResponse {
    let mut before_send = true;
    let Some(h) = handle else { return std::future::pending().await };
    loop {
        // Register before checking so a concurrent Stop cannot be lost.
        let notified = h.wake.notified();
        let reason = (h.check)();
        if reason == StreamInterrupt::Cancelled || (phase != Phase::Initial && reason == StreamInterrupt::UserSteer) {
            return LlmResponse {
                interrupted_by_cancel: reason == StreamInterrupt::Cancelled,
                interrupted_by_steer: reason == StreamInterrupt::UserSteer,
                interrupted_during_backoff: before_send || phase == Phase::Backoff,
                ..Default::default()
            };
        }
        before_send = false;
        notified.await;
    }
}

fn stream_status(error: &Value) -> Option<u16> {
    ["code", "status", "status_code"].iter().find_map(|k| {
        let v = &error[k];
        v.as_u64().and_then(|n| u16::try_from(n).ok()).or_else(|| v.as_str()?.parse().ok())
    })
}

fn overloaded(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("overload") || lower.contains("over capacity")
}

// A provider error inside a successful SSE response is not an empty reply.
// A preceding role, heartbeat or split HTTP chunk does not commit any output.
pub(super) fn check_stream_error(frame: &Value, before_output: bool) -> Result<(), Failure> {
    let Some(error) =
        frame.get("error").filter(|e| !e.is_null()).or_else(|| (frame["type"] == "error").then_some(frame))
    else {
        return Ok(());
    };
    let body = error.to_string();
    let code = stream_status(error);
    let temporary = code.map_or_else(
        || overloaded(&body),
        |status| transient(status) || (500..600).contains(&status),
    );
    let retry = before_output && temporary && permanent_reason(&body).is_none();
    // Keep the status outside the bounded excerpt, even when it comes last in the JSON.
    let snippet = body.chars().take(500).collect::<String>();
    let message = if retry {
        let status = code.map_or_else(|| "overload".to_owned(), |n| n.to_string());
        format!("model stream unavailable: {status} {snippet}")
    } else {
        format!("model stream error: {snippet}")
    };
    Err(Failure {
        message,
        delay: retry.then_some(Duration::ZERO),
        abandoned: false,
        mandatory_reasoning: false,
    })
}

pub(super) struct Call<'a> {
    pub(super) http: &'a reqwest::Client,
    attempts: u32,
    pub(super) needs_reasoning: bool,
}

impl<'a> Call<'a> {
    pub(super) fn new(http: &'a reqwest::Client) -> Self {
        Self { http, attempts: 0, needs_reasoning: false }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.attempts >= MAX_ATTEMPTS
    }

    pub(super) async fn send(
        &mut self,
        request: RequestBuilder,
        opts: &CallOptions,
        provider: &str,
    ) -> Result<Reply, Failure> {
        let phase = if self.attempts == 0 { Phase::Initial } else { Phase::Retry };
        self.attempts += 1;
        tokio::select! {
            biased;
            stop = interrupted(opts.stream_interrupt.as_ref(), phase) => Ok(Reply::Finished(stop)),
            result = attempt(request, provider, opts.stream) => result,
        }
    }

    pub(super) async fn wait(
        &self,
        failure: Failure,
        start: Instant,
        opts: &CallOptions,
    ) -> Result<Option<LlmResponse>, String> {
        if opts.no_retry {
            return Err(failure.message);
        }
        let Some(minimum) = failure.delay.filter(|_| !self.exhausted()) else { return Err(failure.message) };
        let backoff = Duration::from_millis((500 << (self.attempts - 1)) + rand::thread_rng().gen_range(0..250));
        let delay = backoff.max(minimum);
        let deadline = start + BUDGET;
        if Instant::now() + delay >= deadline {
            return Err(failure.message);
        }
        tokio::select! {
            biased;
            stop = interrupted(opts.stream_interrupt.as_ref(), Phase::Backoff) => Ok(Some(stop)),
            _ = sleep(delay) => if Instant::now() < deadline { Ok(None) } else { Err(failure.message) }
        }
    }
}

#[test]
fn probe_short_stream_429_and_500_are_counted() {
    for code in [429, 500] {
        let frame = serde_json::json!({"error": {"code": code, "message": "failed"}});
        let failure = check_stream_error(&frame, true).unwrap_err();
        assert!(model_unavailable(&failure.message));
        assert!(!routine_model_unavailable(&failure.message));
    }
}

#[test]
fn probe_long_stream_429_is_not_an_outage() {
    let frame = serde_json::json!({"error": {"code": 429, "message": "limit", "metadata": {"raw": "x".repeat(600)}}});
    let failure = check_stream_error(&frame, true).unwrap_err();
    assert!(model_unavailable(&failure.message));
    assert!(!routine_model_unavailable(&failure.message));
}

#[test]
fn probe_long_stream_500_is_not_an_outage() {
    let frame = serde_json::json!({"error": {"code": 500, "message": "failed", "metadata": {"raw": "x".repeat(600)}}});
    let failure = check_stream_error(&frame, true).unwrap_err();
    assert!(model_unavailable(&failure.message));
    assert!(!routine_model_unavailable(&failure.message));
}

#[test]
fn stream_outage_status_or_overload_can_follow_the_excerpt() {
    for error in [
        serde_json::json!({"message": "x".repeat(600), "status_code": "503"}),
        serde_json::json!({"message": "x".repeat(600), "type": "overloaded_error"}),
    ] {
        let failure = check_stream_error(&serde_json::json!({"error": error}), true).unwrap_err();
        assert!(routine_model_unavailable(&failure.message));
    }
    assert!(!routine_model_unavailable("model stream unavailable: {\"message\":\"cut off"));
}

#[test]
fn retry_statuses_and_server_delay_are_bounded() {
    for status in 100..600 {
        assert_eq!(transient(status), [408, 425, 429, 500, 502, 503, 504, 529].contains(&status));
    }
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let date = httpdate::fmt_http_date(now + Duration::from_secs(5));
    assert_eq!(retry_after(&date, now), Some(Duration::from_secs(5)));
    assert_eq!(retry_after(&date, now + MAX_WAIT), Some(Duration::ZERO));
    assert_eq!(retry_after("999999", now), Some(Duration::from_secs(10)));
    assert_eq!(retry_after("invalid", now), None);
}

#[tokio::test]
async fn outage_expired_window_refuses_new_work_and_a_pending_stop_costs_nothing() {
    assert_eq!(ATTEMPT, Duration::from_secs(30));
    assert_eq!(BUDGET, Duration::from_secs(45));
    let http = reqwest::Client::new();
    let mut call = Call::new(&http);
    call.attempts = 1;
    let opts = CallOptions {
        stream_interrupt: Some(StreamInterruptHandle {
            check: std::sync::Arc::new(|| StreamInterrupt::Cancelled),
            wake: Default::default(),
        }),
        ..Default::default()
    };
    let expired = call.wait(Failure::timeout("model"), Instant::now() - Duration::from_secs(45), &opts).await;
    assert!(expired.is_err());
    let result = call.send(http.post("http://127.0.0.1:1"), &opts, "model").await;
    assert!(
        matches!(result, Ok(Reply::Finished(reply)) if reply.interrupted_by_cancel && reply.interrupted_during_backoff)
    );
}

#[test]
fn outage_long_credit_error_stays_permanent_across_the_run_api() {
    let body = format!("{} insufficient_quota", "x".repeat(600));
    let failure = http_failure("model", 429, &body, None);
    assert!(failure.delay.is_none());
    assert!(!model_unavailable(&failure.message));
}
