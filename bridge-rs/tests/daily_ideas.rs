//! Settings on every client and a private conversation share one preference.
mod common;

use bipbridge::plans::offers::daily;
use common::{auth, config, TestApp, Urls};
use serde_json::json;

#[tokio::test]
async fn the_switch_reads_the_saved_stop_and_can_restore_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &Urls::default());
    let app = TestApp::new(config.clone());
    let (key, value) = auth();
    let headers = [(key, value.as_str())];
    let path = "/v1/proactive/ideas";
    assert_eq!(app.get(path, &[]).await.status, 401);
    assert_eq!(app.get(path, &headers).await.json(), json!({"enabled": true}));
    daily::on_message(&config, "Arrête les idées du jour").unwrap();
    assert_eq!(app.get(path, &headers).await.json(), json!({"enabled": false}));
    for enabled in [true, false] {
        let body = json!({"enabled": enabled});
        let saved = app.send_json("PUT", path, &headers, &body).await;
        assert_eq!(saved.status, 200, "{}", saved.text());
        assert_eq!(saved.json(), body);
        assert_eq!(daily::enabled(&config), Some(enabled));
    }
}
