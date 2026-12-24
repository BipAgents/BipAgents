//! How much a request may send (audit 2026-10-27 #10). One limit for the whole app, set before routing so that it
//! holds for every way a route reads its body (axum's extractors, `to_bytes`, a stream): 4 MB, raised only on the
//! few routes that take large bodies, each behind its own check:
//!
//! - `POST /v1/files`: `[limits] upload_max_mb`, by its own middleware (files.rs `upload_size_limit`);
//! - `PUT /v1/import/archive`: a whole install sent from a computer, streamed to the disk, up to the size it announced
//!   with its proofs (place_import.rs);
//! - `/family/relay/answer/…`: a home's answer to a call its place kept for it, a shared file in it (64 MB);
//! - `/family/s/{agent}/conversations/{cid}/files`: a relative's file for her conversation (64 MB here, held to
//!   `upload_max_mb` by its handler, shared_files.rs);
//! - a message (`POST /v1/threads/{thread}/messages`): its photos are in the JSON, six at most from an app (16 MB; at
//!   4 MB five detailed ones were refused, and refused again at each try);
//! - the imports the app sends in one body (notes, WhatsApp, another assistant: 60 MB base64-encoded) and the health
//!   days, behind the bridge key.
//!
//! A body announced larger is refused with 413 before it is read; a body that grows past its limit while it is read
//! fails there (413 from the extractors and `web::read_body`).

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Every route but the ones below.
pub const DEFAULT_BYTES: u64 = 4 << 20;
/// A body announced this small is read before its request is answered.
const SMALL_BYTES: u64 = 64 << 10;
/// A home's answer relayed by its place (family_relay.rs).
pub const RELAY_ANSWER_BYTES: u64 = 64 << 20;
/// The imports sent in one body: 60 MB of files, base64-encoded in JSON (notes_import.rs, whatsapp_import, assistant_import).
pub const IMPORT_BYTES: u64 = 96 << 20;
/// The health days the phone sends (health.rs), a message with its photos (threads/send.rs), a paper's photo.
pub const PHOTOS_BYTES: u64 = 16 << 20;

/// The limit for `path`, None when the route keeps its own.
pub fn limit_for(path: &str) -> Option<u64> {
    if path == crate::files::UPLOAD_PATH || path == "/v1/import/archive" {
        return None;
    }
    // a home's answer to a call its place kept for it (family_relay.rs): a shared file can be in it; a relative's file
    // for her conversation with a shared agent (shared_files.rs, its handler holds it to `upload_max_mb`)
    if path.starts_with("/family/relay/answer/") || crate::shared_files::is_upload_path(path) {
        return Some(RELAY_ANSWER_BYTES);
    }
    let import = path.starts_with("/v1/import/whatsapp/")
        || path.starts_with("/v1/assistant-import/")
        || (path.starts_with("/v1/agents/") && path.ends_with("/memory/import"));
    if import {
        return Some(IMPORT_BYTES);
    }
    // a paper's photo (notebook/papers.rs), a message's, in the JSON
    let message = path.starts_with("/v1/threads/") && path.ends_with("/messages");
    if message || path == "/v1/health-data/days" || path == "/v1/notebook/paper" {
        return Some(PHOTOS_BYTES);
    }
    Some(DEFAULT_BYTES)
}

/// 413 with FastAPI's `{"detail"}`; the connection closed (the rest of the body is not read).
pub fn too_large_response() -> Response {
    let body = "{\"detail\":\"request body too large\"}";
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::PAYLOAD_TOO_LARGE;
    let headers = response.headers_mut();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    headers.insert("content-length", HeaderValue::from(body.len()));
    headers.insert("connection", HeaderValue::from_static("close"));
    response
}

/// True when reading a body failed because it went past its limit.
pub fn is_too_large(err: &axum::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = source {
        if e.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        source = e.source();
    }
    false
}

/// The middleware (app.rs): by Content-Length first, then while the body is read (a small one at once).
pub async fn body_limit(request: Request, next: Next) -> Response {
    let Some(limit) = limit_for(request.uri().path()) else {
        return next.run(request).await;
    };
    let announced = request
        .headers()
        .get_all("content-length")
        .iter()
        .filter_map(|v| v.to_str().ok().and_then(|s| s.trim().parse::<u64>().ok()))
        .max();
    if announced.is_some_and(|n| n > limit) {
        return too_large_response();
    }
    let (parts, mut body) = request.into_parts();
    // Read before the answer, whoever answers (a 401, a 404 that never looks at it): the server closes a connection
    // whose request was not read to its end, and the client's next one on it is lost.
    if announced.is_some_and(|n| n <= SMALL_BYTES) {
        body = match axum::body::to_bytes(body, SMALL_BYTES as usize).await {
            Ok(bytes) => Body::from(bytes),
            Err(_) => return crate::web::HttpError::new(400, "the request did not arrive whole").into_response(),
        };
    }
    let body = Body::new(http_body_util::Limited::new(body, limit as usize));
    next.run(Request::from_parts(parts, body)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_by_route() {
        assert_eq!(limit_for("/v1/files"), None);
        assert_eq!(limit_for("/v1/import/archive"), None);
        assert_eq!(limit_for("/family/accept"), Some(DEFAULT_BYTES));
        assert_eq!(limit_for("/v1/agents/vie/memory/import"), Some(IMPORT_BYTES));
        assert_eq!(limit_for("/v1/agents/vie/memory"), Some(DEFAULT_BYTES));
        assert_eq!(limit_for("/v1/import/whatsapp/parse"), Some(IMPORT_BYTES));
        assert_eq!(limit_for("/family/relay/answer/x"), Some(RELAY_ANSWER_BYTES));
        assert_eq!(limit_for("/hermes/vie/v1/runs"), Some(DEFAULT_BYTES));
        assert_eq!(limit_for("/v1/threads/t_1/messages"), Some(PHOTOS_BYTES));
        assert_eq!(limit_for("/v1/threads/t_1/stop"), Some(DEFAULT_BYTES));
    }

    /// 23/12, a flaky release test: a 404 sent before the body came closed the connection the app was about to use again.
    #[tokio::test]
    async fn an_answer_that_reads_no_body_keeps_the_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let app = axum::Router::new()
            .fallback(|| async { StatusCode::NOT_FOUND })
            .layer(axum::middleware::from_fn(body_limit));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        for turn in 0..2 {
            stream.write_all(b"PUT /gone HTTP/1.1\r\nhost: b\r\ncontent-length: 4\r\n\r\n").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100)).await; // the body in a packet of its own, late
            stream.write_all(b"body").await.unwrap();
            let mut answer = [0; 512];
            let read = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut answer)).await;
            let n = read.unwrap().unwrap_or(0);
            assert!(answer[..n].starts_with(b"HTTP/1.1 404"), "request {turn}: {}", String::from_utf8_lossy(&answer[..n]));
        }
    }
}
