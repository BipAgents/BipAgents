//! Retry the HTTP exchange only until the response starts. Once a stream is handed to
//! an adapter, even a partial tool call or a usage frame must never be replayed.
use super::{CallOptions, LlmResponse, StreamInterrupt, StreamInterruptHandle};
use futures::{stream, StreamExt};
use rand::Rng;
use reqwest::{header::RETRY_AFTER, RequestBuilder};
use serde_json::Value;
use std::time::{Duration, SystemTime};
use tokio::time::{sleep, timeout_at, Instant};

const BUDGET: Duration = Duration::from_secs(45);
const ATTEMPT: Duration = Duration::from_secs(18);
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
fn permanent(body: &str) -> bool {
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
    .iter()
    .any(|marker| text.contains(marker))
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

struct Failure {
    message: String,
    delay: Option<Duration>,
}

impl Failure {
    fn network(provider: &str, error: reqwest::Error) -> Self {
        let retry = error.is_timeout()
            || error.is_connect()
            || error.is_body()
            || error.is_decode()
            || (error.is_request() && !error.is_redirect() && !error.is_builder());
        Self { message: format!("{provider} request failed: {error}"), delay: retry.then_some(Duration::ZERO) }
    }
}

async fn attempt(request: RequestBuilder, provider: &str, stream: bool, deadline: Instant) -> Result<Reply, Failure> {
    let network = |error| Failure::network(provider, error);
    let mut response = request.send().await.map_err(network)?;
    let status = response.status().as_u16();
    if !response.status().is_success() || (provider == "model" && status != 200) {
        let delay = response.headers().get(RETRY_AFTER).and_then(|h| retry_after(h.to_str().ok()?, SystemTime::now()));
        // A stalled error body must not turn a known 4xx into a retryable timeout.
        let body = timeout_at(deadline, response.text()).await.ok().and_then(Result::ok).unwrap_or_default();
        if provider == "model" && (status == 400 || transient(status)) && filtered(&body) {
            return Ok(Reply::Finished(LlmResponse {
                finish_reason: Some("content_filter".into()),
                content_filtered: true,
                ..Default::default()
            }));
        }
        let snippet: String = body.chars().take(if provider == "model" { 500 } else { 400 }).collect();
        return Err(Failure {
            message: format!("{provider} HTTP {status}: {snippet}"),
            delay: (transient(status) && !permanent(&body)).then_some(delay.unwrap_or_default()),
        });
    }
    if stream {
        let first = response.chunk().await.map_err(network)?;
        return Ok(Reply::Stream(stream::iter(first.map(Ok)).chain(response.bytes_stream()).boxed()));
    }
    let bytes = response.bytes().await.map_err(network)?;
    let value = serde_json::from_slice::<Value>(&bytes)
        .map_err(|error| Failure { message: format!("{provider} JSON decode failed: {error}"), delay: None })?;
    if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
        let snippet: String = error.to_string().chars().take(500).collect();
        return Err(Failure { message: format!("{provider} error: {snippet}"), delay: None });
    }
    Ok(Reply::Json(value))
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Initial,
    Backoff,
    Retry,
}

async fn interrupted(handle: Option<&StreamInterruptHandle>, phase: Phase) -> Reply {
    let Some(h) = handle else { return std::future::pending().await };
    loop {
        // Register before checking so a concurrent Stop cannot be lost.
        let notified = h.wake.notified();
        let reason = (h.check)();
        if reason == StreamInterrupt::Cancelled || (phase != Phase::Initial && reason == StreamInterrupt::UserSteer) {
            return Reply::Finished(LlmResponse {
                interrupted_by_cancel: reason == StreamInterrupt::Cancelled,
                interrupted_by_steer: reason == StreamInterrupt::UserSteer,
                interrupted_during_backoff: phase == Phase::Backoff,
                ..Default::default()
            });
        }
        notified.await;
    }
}

// A provider error inside a successful SSE response is not an empty reply.
pub(super) fn check_stream_error(frame: &Value) -> Result<(), String> {
    if let Some(error) = frame.get("error").filter(|e| !e.is_null()) {
        return Err(format!("model stream error: {}", error.to_string().chars().take(500).collect::<String>()));
    }
    Ok(())
}

// The changed prompts for empty replies share the same three attempts and wall clock.
pub(super) struct Call<'a> {
    pub(super) http: &'a reqwest::Client,
    deadline: Instant,
    attempts: u32,
}

impl<'a> Call<'a> {
    pub(super) fn new(http: &'a reqwest::Client) -> Self {
        Self { http, deadline: Instant::now() + BUDGET, attempts: 0 }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.attempts >= 3 || Instant::now() >= self.deadline
    }

    pub(super) async fn send(
        &mut self,
        request: RequestBuilder,
        opts: &CallOptions,
        provider: &str,
    ) -> Result<Reply, String> {
        let interrupt = opts.stream_interrupt.as_ref();
        let deadline = self.deadline;
        let mut request = request;
        loop {
            let n = self.attempts;
            self.attempts += 1;
            // A builder error or a non-replayable body gets only its original attempt.
            let next = if n < 2 { request.try_clone() } else { None };
            let until = deadline.min(Instant::now() + ATTEMPT);
            let failure = tokio::select! {
                biased;
                stop = interrupted(interrupt, if n == 0 { Phase::Initial } else { Phase::Retry }) => return Ok(stop),
                result = timeout_at(until, attempt(request, provider, opts.stream, until)) => match result {
                    Ok(Ok(reply)) => return Ok(reply),
                    Ok(Err(failure)) => failure,
                    Err(_) => Failure { message: format!("{provider} request failed: operation timed out"), delay: Some(Duration::ZERO) },
                }
            };
            let (Some(next), Some(minimum)) = (next, failure.delay) else { return Err(failure.message) };
            let backoff = Duration::from_millis((500 << n) + rand::thread_rng().gen_range(0..250));
            let delay = backoff.max(minimum);
            if Instant::now() + delay >= deadline {
                return Err(failure.message);
            }
            tokio::select! {
                biased;
                stop = interrupted(interrupt, Phase::Backoff) => return Ok(stop),
                _ = sleep(delay) => {}
            }
            if Instant::now() >= deadline {
                return Err(failure.message);
            }
            request = next;
        }
    }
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
