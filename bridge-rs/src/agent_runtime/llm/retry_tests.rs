use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout, Instant};

const BUSY: &str = "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n";
const OK: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":10}}\n\ndata: [DONE]\n\n";

// Raw HTTP lets the peer disappear before headers or partway through a declared body.
struct Peer {
    endpoint: ModelEndpoint,
    calls: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    async fn new(replies: Vec<&'static str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = ModelEndpoint {
            provider: "custom".into(),
            model: "test".into(),
            base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            api_key: String::new(),
            supports_vision: false,
            default_reasoning_effort: None,
            provider_order: Vec::new(),
            extra_body: Map::new(),
            max_turns: 4,
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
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
                stream.read_exact(&mut vec![0; length]).await.unwrap();
                let n = count.fetch_add(1, Ordering::SeqCst);
                let reply = replies.get(n).copied().unwrap_or(OK);
                if reply == "stall" {
                    // Hold the connection open until the client's read timeout.
                    let _ = stream.read(&mut [0]).await;
                } else {
                    stream.write_all(reply.as_bytes()).await.unwrap();
                }
            }
        });
        Self { endpoint, calls, task }
    }

    async fn run(
        &self,
        interrupt: Option<StreamInterruptHandle>,
        text: &mut String,
        usage: &mut Vec<CallUsage>,
    ) -> Result<LlmResponse, String> {
        chat_with_resilience_interruptible(
            &reqwest::Client::builder().no_proxy().build().unwrap(),
            &self.endpoint,
            &[json!({"role":"user","content":"Hello"})],
            &[],
            &[],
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
    let reply = peer.run(None, &mut text, &mut usage).await.unwrap();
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
    assert!(start.elapsed() >= Duration::from_secs(1));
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
async fn read_timeout_before_headers_recovers() {
    let peer = Peer::new(vec!["stall"]).await;
    let http = reqwest::Client::builder().no_proxy().read_timeout(Duration::from_millis(250)).build().unwrap();
    let opts = CallOptions { stream: true, ..Default::default() };
    let reply =
        timeout(Duration::from_secs(4), chat_once(&http, &peer.endpoint, &[], &[], &opts, &HashSet::new(), |_| {}))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(reply.content, "ok");
    assert_eq!(peer.count(), 2);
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
