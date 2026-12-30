//! Hermes patches of ours lost in part on the way to the Rust engine (30/12), each on the wire of the provider it was for.
use super::*;

/// One streamed call to `provider` at `path`, answered with `frames`: what came of it, and the body it sent.
async fn called(provider: &str, path: &str, frames: &str, messages: &[Value]) -> (Result<super::super::llm::LlmResponse, String>, Value) {
    let seen = Arc::new(Mutex::new(Value::Null));
    let (log, frames) = (seen.clone(), frames.to_owned());
    let app = Router::new().route(path, post(move |axum::Json(body): axum::Json<Value>| {
        *log.lock().unwrap() = body;
        async move { ([(header::CONTENT_TYPE, "text/event-stream")], frames) }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}{}", socket.local_addr().unwrap(), path.rsplit_once('/').unwrap().0);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &base, "a-model");
    let endpoint = ModelEndpoint { provider: provider.into(), ..load_profile(&cfg, &agent).model };
    let opts = super::super::llm::CallOptions { stream: true, ..Default::default() };
    let said = super::super::llm::chat_once(&reqwest::Client::new(), &endpoint, messages, &[], &opts, &HashSet::new(), |_| {}).await;
    server.abort();
    let body = seen.lock().unwrap().clone();
    (said, body)
}

const CLAUDE: (&str, &str) = ("anthropic", "/v1/messages");
const CHATGPT: (&str, &str) = ("openai-codex", "/codex/responses");

fn claude(text: &str, stop: &str) -> String {
    let delta = json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}});
    let end = json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 7}});
    format!("data: {delta}\n\ndata: {end}\n\ndata: {{\"type\":\"message_stop\"}}\n\n")
}

#[tokio::test]
async fn a_photo_goes_to_claude_and_chatgpt_in_their_own_form() {
    let messages = [json!({"role": "user", "content": [
        {"type": "text", "text": "Que vois-tu ?"}, {"type": "text", "text": ""},
        {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,QUJD"}},
        {"type": "image_url", "image_url": {"url": "https://example.org/a.png"}}]}),
        json!({"role": "user", "content": [{"type": "text", "text": "Et"}, {"type": "text", "text": "là ?"}]})];
    let (said, body) = called(CLAUDE.0, CLAUDE.1, &claude("Un chat.", "end_turn"), &messages).await;
    assert_eq!(said.unwrap().content, "Un chat.");
    assert_eq!(body["messages"][0]["content"], json!([
        {"type": "text", "text": "Que vois-tu ?"},
        {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "QUJD"}},
        {"type": "image", "source": {"type": "url", "url": "https://example.org/a.png"}}]));
    assert_eq!(body["messages"][1]["content"], "Et\nlà ?");
    let done = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Un chat.\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\n";
    let (said, body) = called(CHATGPT.0, CHATGPT.1, done, &messages).await;
    assert_eq!(said.unwrap().content, "Un chat.");
    assert_eq!(body["input"][0]["content"], json!([
        {"type": "input_text", "text": "Que vois-tu ?"},
        {"type": "input_image", "image_url": "data:image/jpeg;base64,QUJD"},
        {"type": "input_image", "image_url": "https://example.org/a.png"}]));
    assert_eq!(body["input"][1]["content"], json!([{"type": "input_text", "text": "Et\nlà ?"}]));
}
