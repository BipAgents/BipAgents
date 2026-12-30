use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout, Duration, Instant};

const BUSY: &str = "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n";
const OK: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":10}}\n\ndata: [DONE]\n\n";

// Raw HTTP lets the peer disappear before headers or partway through a declared body.
struct Peer {
    endpoint: ModelEndpoint,
    calls: Arc<AtomicUsize>,
    bodies: Arc<std::sync::Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    async fn new(replies: Vec<&'static str>) -> Self {
        Self::scripted(replies.into_iter().map(|reply| (0, "", 0, reply)).collect()).await
    }

    async fn scripted(replies: Vec<(u64, &'static str, u64, &'static str)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = ModelEndpoint {
            wait: ModelWait::Local,
            provider: "custom".into(),
            model: "test".into(),
            base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            api_key: String::new(),
            supports_vision: false,
            blind: false,
            default_reasoning_effort: None,
            provider_order: Vec::new(),
            extra_body: Map::new(),
            max_turns: 4,
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = bodies.clone();
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(socket);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = size.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                stream.read_exact(&mut bytes).await.unwrap();
                received.lock().unwrap().push(serde_json::from_slice(&bytes).unwrap());
                let n = count.fetch_add(1, Ordering::SeqCst);
                let (delay, first, pause, reply) = replies.get(n).copied().unwrap_or((0, "", 0, OK));
                if delay > 0 {
                    sleep(Duration::from_millis(delay)).await;
                }
                if !first.is_empty() {
                    let _ = stream.write_all(first.as_bytes()).await;
                    sleep(Duration::from_millis(pause)).await;
                }
                if let Some(body) = reply.strip_prefix("bytewise:") {
                    // HTTP chunk boundaries survive TCP coalescing. Split every code point and SSE field.
                    let mut wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
                    for byte in body.bytes() {
                        wire.extend_from_slice(&[b'1', b'\r', b'\n', byte, b'\r', b'\n']);
                    }
                    wire.extend_from_slice(b"0\r\n\r\n");
                    stream.write_all(&wire).await.unwrap();
                } else if reply == "stall" {
                    // Hold the connection open until the client's read timeout.
                    let _ = stream.read(&mut [0]).await;
                } else {
                    let _ = stream.write_all(reply.as_bytes()).await;
                }
            }
        });
        Self { endpoint, calls, bodies, task }
    }

    async fn run(
        &self,
        interrupt: Option<StreamInterruptHandle>,
        text: &mut String,
        usage: &mut Vec<CallUsage>,
    ) -> Result<LlmResponse, String> {
        let tools = [json!({"type":"function","function":{"name":"write","parameters":{"type":"object"}}})];
        chat_with_resilience_interruptible(
            &reqwest::Client::builder().no_proxy().build().unwrap(),
            &self.endpoint,
            &[json!({"role":"user","content":"Hello"})],
            &tools,
            &tools,
            None,
            true,
            &HashSet::new(),
            None,
            interrupt,
            || None,
            |s| text.push_str(s),
            |u| usage.push(u.clone()),
        )
        .await
    }

    fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn busy_then_success_charges_one_reply() {
    let peer = Peer::new(vec![BUSY]).await;
    let (mut text, mut usage) = (String::new(), Vec::new());
    let start = Instant::now();
    let reply = peer.run(None, &mut text, &mut usage).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(peer.count(), 2);
    assert_eq!(text, "ok");
    assert_eq!(reply.content, text);
    assert_eq!(usage.len(), 1);
    assert_eq!((usage[0].input_tokens, usage[0].output_tokens), (100, 10));
}

#[tokio::test]
async fn rate_limit_waits_for_retry_after() {
    let peer = Peer::new(vec!["HTTP/1.1 429 Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n"]).await;
    let start = Instant::now();
    peer.run(None, &mut String::new(), &mut vec![]).await.unwrap();
    assert!((Duration::from_secs(1)..Duration::from_secs(5)).contains(&start.elapsed()));
    assert_eq!(peer.count(), 2);
}

#[tokio::test]
async fn disconnect_before_response_recovers() {
    for first in ["", "HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n"] {
        let peer = Peer::new(vec![first]).await;
        let reply = peer.run(None, &mut String::new(), &mut vec![]).await.unwrap();
        assert_eq!(reply.content, "ok");
        assert_eq!(peer.count(), 2);
    }
}

#[tokio::test]
async fn permanent_errors_are_final_even_behind_a_rate_limit() {
    for reply in [
        "HTTP/1.1 200 OK\r\n\r\ndata: {\"error\":{\"code\":\"insufficient_quota\"}}\n\n",
        "HTTP/1.1 429 Limit\r\n\r\n{\"error\":{\"code\":\"credit_limit_exceeded\"}}",
        "HTTP/1.1 400 Invalid\r\n\r\nbad message",
        "HTTP/1.1 429 Limit\r\n\r\n{\"error\":{\"code\":\"insufficient_quota\"}}",
        "HTTP/1.1 503 Busy\r\n\r\n{\"error\":{\"message\":\"Insufficient credits\"}}",
        "HTTP/1.1 429 Limit\r\n\r\n{\"error\":{\"code\":\"content_filter\"}}",
    ] {
        let peer = Peer::new(vec![reply]).await;
        let result = peer.run(None, &mut String::new(), &mut vec![]).await;
        assert!(result.is_err() || result.unwrap().content_filtered);
        assert_eq!(peer.count(), 1);
    }
}

#[tokio::test]
async fn never_replay_a_broken_text_or_tool_stream() {
    for (first, expected) in [
        ("HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n", "hello"),
        ("HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"t\",\"function\":{\"name\":\"write\"}}]}}]}\n\n", ""),
    ] {
        let peer = Peer::new(vec![first]).await;
        let mut text = String::new();
        // the connection breaks before its end: the turn fails (never saved as complete), and is never replayed
        let error = peer.run(None, &mut text, &mut vec![]).await.unwrap_err();
        assert!(error.starts_with("model stream read failed"), "{error}");
        assert_eq!(text, expected);
        assert_eq!(peer.count(), 1);
    }
}

#[tokio::test]
async fn three_failures_end_without_usage() {
    let peer = Peer::new(vec![BUSY; 3]).await;
    let mut usage = vec![];
    let error = peer.run(None, &mut String::new(), &mut usage).await.unwrap_err();
    assert!(error.starts_with("model HTTP 503:"));
    assert_eq!(peer.count(), 3);
    assert!(usage.is_empty());
}

#[tokio::test]
async fn stop_or_steer_interrupts_backoff_without_charging() {
    for reason in [StreamInterrupt::Cancelled, StreamInterrupt::UserSteer] {
        let peer = Peer::new(vec!["HTTP/1.1 429 Busy\r\nRetry-After: 30\r\nContent-Length: 0\r\n\r\n"]).await;
        let flag = Arc::new(AtomicBool::new(false));
        let check = flag.clone();
        let wake = Arc::new(tokio::sync::Notify::new());
        let handle = StreamInterruptHandle {
            check: Arc::new(move || if check.load(Ordering::SeqCst) { reason } else { StreamInterrupt::None }),
            wake: wake.clone(),
        };
        let mut usage = vec![];
        let mut text = String::new();
        let run = peer.run(Some(handle), &mut text, &mut usage);
        let stop = async {
            while peer.count() == 0 {
                sleep(Duration::from_millis(5)).await;
            }
            sleep(Duration::from_millis(100)).await;
            flag.store(true, Ordering::SeqCst);
            wake.notify_waiters();
        };
        let (reply, ()) = timeout(Duration::from_secs(2), async { tokio::join!(run, stop) }).await.unwrap();
        let reply = reply.unwrap();
        assert_eq!(reply.interrupted_by_cancel, reason == StreamInterrupt::Cancelled);
        assert_eq!(reply.interrupted_by_steer, reason == StreamInterrupt::UserSteer);
        assert_eq!(peer.count(), 1);
        assert!(usage.is_empty());
    }
}

#[tokio::test]
async fn read_timeout_before_headers_never_replays_prefill() {
    let peer = Peer::new(vec!["stall"]).await;
    let http = reqwest::Client::builder().no_proxy().read_timeout(Duration::from_millis(250)).build().unwrap();
    let opts = CallOptions { stream: true, ..Default::default() };
    let error =
        timeout(Duration::from_secs(4), chat_once(&http, &peer.endpoint, &[], &[], &opts, &HashSet::new(), |_| {}))
            .await
            .unwrap()
            .unwrap_err();
    assert!(error.ends_with("first byte timed out"));
    assert_eq!(peer.count(), 1);
}

#[tokio::test]
async fn changed_empty_reply_and_transport_retries_share_the_limit() {
    let empty = "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":7}}\n\n";
    let peer = Peer::new(vec![empty, BUSY, BUSY]).await;
    let mut usage = vec![];
    let error = peer.run(None, &mut String::new(), &mut usage).await.unwrap_err();
    assert!(error.starts_with("model HTTP 503:"), "{error}");
    assert_eq!(peer.count(), 3);
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].input_tokens, 7);
}

const JSON: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}";
const ROLE: &str = "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n";
const EMPTY: &str = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":5}}\n\n";

#[tokio::test]
async fn outage_slow_healthy_stream_needs_one_request() {
    let mut peer = Peer::scripted(vec![(26_200, "", 0, OK)]).await;
    peer.endpoint.wait = ModelWait::Offer;
    assert_eq!(peer.run(None, &mut String::new(), &mut vec![]).await.unwrap().content, "ok");
    assert_eq!(peer.count(), 1);
}

#[tokio::test]
async fn outage_last_attempt_can_finish_after_the_launch_window() {
    let peer = Peer::scripted(vec![(23_000, "", 0, BUSY), (24_000, "", 0, OK)]).await;
    assert_eq!(peer.run(None, &mut String::new(), &mut vec![]).await.unwrap().content, "ok");
    assert_eq!(peer.count(), 2);
}

#[tokio::test]
async fn outage_non_stream_body_keeps_the_long_timeout() {
    let (headers, body) = JSON.split_at(JSON.find('{').unwrap());
    let peer = Peer::scripted(vec![(0, headers, 32_000, body)]).await;
    let reply =
        chat_once(&reqwest::Client::new(), &peer.endpoint, &[], &[], &CallOptions::default(), &HashSet::new(), |_| {})
            .await
            .unwrap();
    assert_eq!(reply.content, "ok");
    assert_eq!(peer.count(), 1);
}

/// Without streaming a provider sends its headers only once the whole reply is generated: headers after 30 s are
/// still a healthy reply, never cut nor sent again (review 16/12, mutation R2).
#[tokio::test]
async fn outage_non_stream_late_headers_keep_the_long_timeout() {
    let peer = Peer::scripted(vec![(32_000, "", 0, JSON)]).await;
    let reply =
        chat_once(&reqwest::Client::new(), &peer.endpoint, &[], &[], &CallOptions::default(), &HashSet::new(), |_| {})
            .await
            .unwrap();
    assert_eq!(reply.content, "ok");
    assert_eq!(peer.count(), 1);
}

#[tokio::test]
async fn outage_long_stream_still_recovers_an_empty_completion() {
    let peer = Peer::scripted(vec![(0, ROLE, 46_000, EMPTY), (0, "", 0, JSON)]).await;
    let mut usage = vec![];
    let result = peer.run(None, &mut String::new(), &mut usage).await.unwrap();
    assert_eq!(result.content, "ok");
    assert_eq!((peer.count(), usage.len(), usage[0].output_tokens), (2, 2, 5));
}

#[tokio::test]
async fn outage_stream_errors_retry_only_before_text_and_tools() {
    for frame in [
        "data: {\"error\":{\"code\":502}}\n\n",
        "data: {\"error\":{\"status\":\"520\"}}\n\n",
        "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\n",
    ] {
        let peer = Peer::scripted(vec![(0, ROLE, 10, frame)]).await;
        let (mut text, mut usage) = (String::new(), vec![]);
        peer.run(None, &mut text, &mut usage).await.unwrap();
        assert_eq!((peer.count(), text.as_str(), usage.len()), (2, "ok", 1));
    }
    for first in [
        "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"start\"}}]}\n\n",
        "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"t\"}]}}]}\n\n",
    ] {
        let peer = Peer::scripted(vec![(0, first, 10, "data: {\"error\":{\"code\":503}}\n\n")]).await;
        assert!(peer.run(None, &mut String::new(), &mut vec![]).await.is_err());
        assert_eq!(peer.count(), 1);
    }
}

#[tokio::test]
async fn outage_empty_recovery_never_starts_a_fourth_request() {
    let empty_json = "HTTP/1.1 200 OK\r\n\r\n{\"choices\":[{\"message\":{}}]}";
    let peer =
        Peer::scripted(vec![(0, ROLE, 1, EMPTY), (0, "", 0, empty_json), (0, "", 0, empty_json), (0, "", 0, JSON)])
            .await;
    let reply = peer.run(None, &mut String::new(), &mut vec![]).await.unwrap();
    assert!(reply.content.is_empty());
    assert_eq!(peer.count(), 3);
}

#[tokio::test]
async fn sse_utf8_bytewise_text_survives_without_finish_or_done() {
    for (provider, body) in [
        ("custom", "bytewise:data: {\"choices\":[{\"delta\":{\"content\":\"éç🏃\"}}]}\r\n\r\n"),
        ("codex", "bytewise:data: {\"type\":\"response.output_text.delta\",\"delta\":\"éç🏃\"}\r\n\r\n"),
        ("anthropic", "bytewise:data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"éç🏃\"}}\r\n\r\n"),
    ] {
        let mut peer = Peer::new(vec![body]).await;
        peer.endpoint.provider = provider.into();
        let mut text = String::new();
        let reply = peer.run(None, &mut text, &mut vec![]).await.unwrap();
        assert_eq!(text, "éç🏃", "{provider}");
        assert_eq!(reply.content, text);
        assert_eq!(peer.count(), 1);
    }
}

#[tokio::test]
async fn sse_utf8_never_dispatch_a_cut_tool_batch_and_ask_three_times_at_most() {
    for (provider, body) in [
        ("custom", r#"bytewise:data: {"choices":[{"delta":{"tool_calls":[{"id":"a","index":0,"function":{"name":"first","arguments":"{}"}},{"id":"b","index":1,"function":{"name":"write","arguments":"{\"key\":"}}]}}]}

"#),
        ("custom", "bytewise:data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"name\":\"write\"}}]}}]}\n\n"),
        ("codex", "bytewise:data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"name\":\"write\"}}\n\n"),
        ("anthropic", "bytewise:data: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\",\"name\":\"write\"}}\n\n"),
    ] {
        let mut peer = Peer::new(vec![body; 5]).await;
        peer.endpoint.provider = provider.into();
        let mut usage = vec![];
        let error = peer.run(None, &mut String::new(), &mut usage).await.unwrap_err();
        assert!(error.contains("incomplete tool call"), "{provider}: {error}");
        assert_eq!((peer.count(), usage.len()), (3, 3));
    }
}

#[tokio::test]
async fn sse_utf8_text_is_final_with_either_marker_or_no_last_newline() {
    for body in [
        "bytewise:data: {\"choices\":[{\"delta\":{\"content\":\"frérot\"},\"finish_reason\":\"stop\"}]}\n\n",
        "bytewise:data: {\"choices\":[{\"delta\":{\"content\":\"frérot\"}}]}\n\ndata: [DONE]\n\n",
        "bytewise:data: {\"choices\":[{\"delta\":{\"content\":\"frérot\"}}]}",
        // the connection broken after the finish reason (no HTTP trailer): the reply is complete
        "HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"frérot\"},\"finish_reason\":\"stop\"}]}\n\n",
    ] {
        let peer = Peer::new(vec![body]).await;
        let mut text = String::new();
        let reply = peer.run(None, &mut text, &mut vec![]).await.unwrap();
        assert_eq!(text, "frérot");
        assert_eq!(reply.content, text);
        assert!(reply.tool_calls.is_empty());
        assert_eq!(peer.count(), 1);
    }
}

#[tokio::test]
async fn sse_utf8_cut_inside_first_event_is_not_an_empty_reply() {
    let peer = Peer::new(vec![r#"bytewise:data: {"choices":[{"delta":{"tool_calls":[{"function":{"name":"write"#]).await;
    let reply = peer.run(None, &mut String::new(), &mut vec![]).await.unwrap();
    assert_eq!((reply.content.as_str(), reply.tool_calls.len(), peer.count()), ("ok", 0, 2));
}

#[tokio::test]
async fn sse_utf8_tool_arguments_need_a_complete_object_and_a_finished_batch() {
    let good = Peer::new(vec![r#"bytewise:data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"write","arguments":"{\"word\":\"é"}}]}}]}

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ç🏃\"}"}}]},"finish_reason":"tool_calls"}]}

"#]).await;
    let reply = good.run(None, &mut String::new(), &mut vec![]).await.unwrap();
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].arguments, r#"{"word":"éç🏃"}"#);
    let broken = Peer::new(vec![r#"bytewise:data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"write","arguments":"{\"word\":\"é"}}]}}]}

data: [DONE]

"#]).await;
    let reply = broken.run(None, &mut String::new(), &mut vec![]).await.unwrap();
    assert_eq!((reply.content.as_str(), reply.tool_calls.len(), broken.count()), ("ok", 0, 2));
}

#[tokio::test]
async fn offer_retries_a_first_byte_timeout_only_once() {
    for second in [OK, BUSY, "stall"] {
        let mut peer = Peer::new(vec!["stall", second]).await;
        peer.endpoint.wait = ModelWait::Offer;
        let mut text = String::new();
        let mut usage = vec![];
        let request = peer.run(None, &mut text, &mut usage);
        let jump = async {
            for n in 1..=if second == "stall" { 2 } else { 1 } {
                while peer.count() < n {
                    tokio::task::yield_now().await;
                }
                jump_clock(31).await;
            }
        };
        let start = Instant::now();
        let (result, ()) = tokio::join!(request, jump);
        assert_eq!(peer.count(), 2);
        if second == OK {
            assert_eq!(result.unwrap().content, "ok");
            assert_eq!(usage.len(), 1);
            assert!(start.elapsed() < Duration::from_secs(35));
        } else {
            assert!(result.is_err());
        }
    }
}

#[tokio::test]
async fn offer_abandons_a_stalled_partial_reply_without_replay() {
    for (provider, first, label) in [
        (
            "custom",
            "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "model stream read failed",
        ),
        (
            "codex",
            "HTTP/1.1 200 OK\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
            "responses stream read error",
        ),
        (
            "anthropic",
            "HTTP/1.1 200 OK\r\n\r\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "anthropic stream read error",
        ),
    ] {
        let mut peer = Peer::scripted(vec![(0, first, 0, "stall")]).await;
        peer.endpoint.provider = provider.into();
        peer.endpoint.wait = ModelWait::Offer;
        let seen = tokio::sync::Notify::new();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let opts = CallOptions { stream: true, ..Default::default() };
        let allowed = HashSet::new();
        let request = chat_once(&http, &peer.endpoint, &[], &[], &opts, &allowed, |text| {
            assert_eq!(text, "hi");
            seen.notify_one();
        });
        let jump = async {
            timeout(Duration::from_secs(5), seen.notified()).await.unwrap();
            jump_clock(181).await;
        };
        let (result, ()) = tokio::join!(request, jump);
        let error = result.unwrap_err();
        assert_eq!(error, format!("{label}: idle timeout"));
        assert_eq!(super::super::failure_reason(&error).0, "stream_idle_timeout");
        assert_eq!(peer.count(), 1);
    }
}

// Keep the loopback socket real. Only jump the clock once the peer has
// received the request, or the client has consumed the preceding delta.
#[tokio::test]
async fn managed_first_byte_and_decode_have_separate_deadlines() {
    const START: &str = "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"starting\"}}]}\n\n";
    let tail = OK.split_once("\r\n\r\n").unwrap().1;
    for (first, delay, expected) in [
        ("HTTP/1.1 200 OK\r\n\r\n", 31, "first byte timed out"),
        (START, 181, "idle timeout"),
    ] {
        let mut peer = Peer::scripted(vec![(0, first, 0, "stall")]).await;
        peer.endpoint.wait = if first == START { ModelWait::Offer } else { ModelWait::Cloud };
        let seen = tokio::sync::Notify::new();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let opts = CallOptions { stream: true, ..Default::default() };
        let allowed = HashSet::new();
        let request = chat_once(&http, &peer.endpoint, &[], &[], &opts, &allowed, |_| seen.notify_one());
        let jump = async {
            if first == START {
                seen.notified().await;
            } else {
                while peer.count() == 0 {
                    tokio::task::yield_now().await;
                }
            }
            jump_clock(delay).await;
        };
        let (result, ()) = tokio::join!(request, jump);
        assert!(result.unwrap_err().ends_with(expected));
        assert_eq!(peer.count(), 1);
    }

    // 20 seconds to start, then 170 seconds of decode: 190 seconds in
    // total, with neither phase exceeding its own deadline.
    let mut peer = Peer::scripted(vec![(20_000, START, 170_000, tail)]).await;
    peer.endpoint.wait = ModelWait::Offer;
    let seen = tokio::sync::Notify::new();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let opts = CallOptions { stream: true, ..Default::default() };
    let allowed = HashSet::new();
    let request = chat_once(&http, &peer.endpoint, &[], &[], &opts, &allowed, |_| seen.notify_one());
    let jump = async {
        while peer.count() == 0 {
            tokio::task::yield_now().await;
        }
        jump_clock(21).await;
        seen.notified().await;
        jump_clock(171).await;
    };
    let (result, ()) = tokio::join!(request, jump);
    assert_eq!(result.unwrap().content, "startingok");
    assert_eq!(peer.count(), 1);
}

async fn jump_clock(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

const REQUIRED: &str = "HTTP/1.1 400 Invalid\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"Reasoning is mandatory for this endpoint and cannot be disabled.\"}}";

#[tokio::test]
async fn mandatory_reasoning_stream_retries_once_and_keeps_low_during_recovery() {
    let mut peer = Peer::new(vec![REQUIRED, "HTTP/1.1 200 OK\r\n\r\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n", JSON]).await;
    peer.endpoint.default_reasoning_effort = Some("none".into());
    let mut usage = vec![];
    let reply = peer.run(None, &mut String::new(), &mut usage).await.unwrap();
    assert_eq!(reply.content, "ok");
    assert_eq!(usage.len(), 2);
    let bodies = peer.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0]["reasoning_effort"], "none");
    assert_eq!(bodies[1]["stream"], true);
    assert_eq!(bodies[2]["stream"], false);
    for body in &bodies[1..] {
        assert_eq!(body["reasoning_effort"], "low");
        assert!(body.get("chat_template_kwargs").is_none());
    }
}

#[tokio::test]
async fn a_second_refusal_is_final_whatever_the_level() {
    for effort in ["none", "low", "high"] {
        let mut peer = Peer::new(vec![REQUIRED, REQUIRED]).await;
        peer.endpoint.default_reasoning_effort = Some(effort.into());
        assert!(peer.run(None, &mut String::new(), &mut vec![]).await.is_err());
        assert_eq!(peer.count(), 2);
    }
}

/// 1.3 sent home servers a `reasoning` object, which most of them skip (Alex, 25/12).
#[tokio::test]
async fn a_home_server_gets_the_level_in_the_field_it_reads_and_answers_without_it_when_it_refuses() {
    let options = |level: Value| CallOptions { reasoning: Some(level), ..Default::default() };
    let mut peer = Peer::new(vec![]).await;
    for (model, level, sent) in [
        ("dgx-spark", json!({"enabled":true,"effort":"medium"}), "medium"),
        ("dgx-spark", json!({"enabled":false}), "none"),
        ("GLM-5.3-Flash-EXL3", json!({"enabled":false}), "none"),
        ("DeepSeek-V4.1-Flash-1214", json!({"enabled":false}), "none"),
        ("GLM-5.3-Flash-EXL3", json!({"enabled":true,"effort":"high"}), "high"),
    ] {
        peer.endpoint.model = model.into();
        let body = build_payload(&peer.endpoint, &[], &[], &options(level.clone()));
        assert_eq!(body["reasoning_effort"], sent, "{model}");
        assert!(body.get("reasoning").is_none());
        let endpoint = ModelEndpoint { base_url: "https://openrouter.ai/api/v1".into(), ..peer.endpoint.clone() };
        let routed = build_payload(&endpoint, &[], &[], &options(level));
        let routed_level = if sent == "none" && model.starts_with("GLM") { "low" } else { sent }; // a provider's GLM
        assert_eq!(routed["reasoning"], if routed_level == "none" { json!({"enabled":false}) } else { json!({"effort":routed_level}) }, "{model}");
        assert!(routed.get("reasoning_effort").is_none());
    }
    const REFUSED: &str = "HTTP/1.1 400 Invalid\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"reasoning_effort: Input should be 'low', 'medium' or 'high'\"}}";
    const XAI: &str = "HTTP/1.1 400 Invalid\r\nConnection: close\r\n\r\n{\"error\":\"This model does not support parameter reasoningEffort.\"}";
    const OLLAMA: &str = "HTTP/1.1 400 Invalid\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"gemma3 does not support thinking\"}}";
    const TEMPLATE: &str = "HTTP/1.1 500 Error\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"Unexpected reasoning_effort in the template\"}}";
    const MUTE: &str = "HTTP/1.1 400 Invalid\r\nConnection: close\r\n\r\n";
    const UNSAID: &str = "HTTP/1.1 422 Invalid\r\nConnection: close\r\n\r\n{\"error\":\"invalid request\"}";
    for (first, second, level) in [(MUTE, OK, "low"), (UNSAID, OK, "none"), (REFUSED, OK, "none"), (REFUSED, REFUSED, "none"), (XAI, OK, "low"), (OLLAMA, OK, "low"), (TEMPLATE, OK, "low"), (TEMPLATE, OK, "none")] {
        let mut peer = Peer::new(vec![first, second]).await;
        peer.endpoint.default_reasoning_effort = Some(level.into());
        let reply = peer.run(None, &mut String::new(), &mut vec![]).await;
        assert_eq!((reply.is_ok(), peer.count()), (second == OK, 2), "{first}");
        let bodies = peer.bodies.lock().unwrap();
        assert_eq!(bodies[0]["reasoning_effort"], level);
        assert!(bodies[1].get("reasoning_effort").is_none());
    }
}

#[tokio::test]
async fn mandatory_reasoning_short_calls_preserve_the_body_and_stop_after_one_retry() {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for (first, last, expected, count) in [
        (REQUIRED, JSON, 200, 2),
        (REQUIRED, REQUIRED, 400, 2),
        ("HTTP/1.1 400 Invalid\r\n\r\nMissing reasoning_content", JSON, 400, 1),
        ("HTTP/1.1 429 Busy\r\n\r\nReasoning is mandatory", JSON, 429, 1),
    ] {
        let peer = Peer::new(vec![first, last]).await;
        let base = "https://api.eurouter.ai/api/v1";
        let mut body = crate::offer_ideas::pass_body("unknown-model", base, "test", &["first".into()]);
        let request = http.post(&peer.endpoint.base_url);
        let (status, _) = crate::model_route::send_short(request, &body).await.unwrap();
        assert_eq!((status, peer.count()), (expected, count));
        let bodies = peer.bodies.lock().unwrap();
        assert_eq!(bodies[0], body);
        if count == 2 {
            body["reasoning_effort"] = json!("low");
            assert_eq!(bodies[1], body);
        }
    }
}

#[tokio::test]
async fn mandatory_reasoning_profile_switches_are_local_and_other_options_survive() {
    let mut peer = Peer::new(vec![]).await;
    peer.endpoint.base_url = "https://api.eurouter.ai/api/v1".into();
    peer.endpoint.extra_body.insert("chat_template_kwargs".into(), json!({"enable_thinking":false,"locale":"fr"}));
    let opts = CallOptions { disable_thinking_for_recovery: true, ..Default::default() };
    let body = build_payload(&peer.endpoint, &[], &[], &opts);
    assert_eq!(body["chat_template_kwargs"], json!({"locale":"fr"}));
    assert_eq!(body["reasoning_effort"], "none");
    assert_eq!(body["provider"]["data_collection"], "deny");
    assert_eq!(body["provider"]["max_retention_days"], 0);
}
