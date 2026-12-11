//! `/health` never waits long on the voice servers (lab 09/12): a place held at its MemoryHigh slowed the shared
//! Pocket (in the agents' slice), and every `/health` took Pocket's 2 s timeout while the door itself answered at
//! once. Once it has an answer of before, `/health` waits at most `HEALTH_VOICES_WAIT` and gives that one.

mod common;

use std::time::Instant;

use axum::http::StatusCode;
use common::*;

#[tokio::test]
async fn health_does_not_wait_on_a_stalled_voice_server_twice() {
    // a Pocket that takes the connection and never answers (a process slowed to a crawl)
    let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = stalled.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let urls = Urls { pocket: format!("http://127.0.0.1:{port}"), ..Urls::default() };
    let config = bipbridge::config::parse_config(&config_dict(dir.path(), &urls), None).unwrap();
    let app = TestApp::new(config);
    let first = Instant::now();
    let resp = app.get("/health", &[]).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json()["pocket"], false);
    assert!(first.elapsed().as_secs_f64() >= 1.5, "the first answer waits for it");
    for _ in 0..3 {
        let again = Instant::now();
        let resp = app.get("/health", &[]).await;
        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.json()["pocket"], false, "the answer of before");
        assert!(again.elapsed() < bipbridge::app::HEALTH_VOICES_WAIT * 2, "{:?}", again.elapsed());
    }
    drop(stalled);
}
