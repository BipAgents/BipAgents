//! A file sent to an agent outlives its 30 days while one of the agent's routines reads it (29/12: Support's reply kit,
//! read at 13:00 and 18:00, went 30 days after it was sent). The purge as the bridge runs it.

mod common;

use std::time::Duration;

use bipbridge::app::AppOptions;
use bipbridge::py::time_time;
use common::fakes::{wait_until, FakeBackend};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn a_file_a_routine_reads_outlives_its_30_days() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeBackend::start().await;
    let mut config = common::config(dir.path(), &fake.urls());
    config.limits.purge_interval_seconds = 1;
    let uploads = dir.path().join("uploads/wellness/2026-11");
    std::fs::create_dir_all(&uploads).unwrap();
    let [kit, logo, other] = ["0123456789a0-kit.md", "0123456789a1-logo.png", "0123456789a2-other.pdf"].map(|name| {
        let path = uploads.join(name);
        std::fs::write(&path, b"x").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(40 * 86400);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
        path
    });
    let seen = "/home/hermes/.hermes/profiles/wellness/uploads/2026-11";
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let photo = json!([{"agent": "wellness", "path": format!("{seen}/0123456789a1-logo.png"), "at": time_time() - 40.0 * 86400.0}]);
    std::fs::write(data.join("sent-photos.json"), photo.to_string()).unwrap();
    let routines = json!({"migrated": ["wellness"], "routines": [{
        "id": "midi", "agent": "wellness", "name": "Réponses", "enabled": false,
        "prompt": format!("Réponds avec {seen}/0123456789a0-kit.md et {seen}/0123456789a1-logo.png."),
        "schedule": {"kind": "cron", "expr": "0 13 * * *"},
    }]});
    std::fs::write(data.join("routines.json"), routines.to_string()).unwrap();

    let app = common::TestApp::with_options(config, AppOptions { start_background: true });
    assert!(wait_until(|| !other.exists(), Duration::from_secs(30)).await, "the file nothing reads was not purged");
    tokio::time::sleep(Duration::from_secs(3)).await; // whole rounds more
    assert!(kit.exists(), "the kit its paused routine reads was purged");
    assert!(logo.exists(), "the photo its paused routine reads was purged");

    assert!(bipbridge::routines::delete(&app.app.state.config(), "midi"));
    assert!(wait_until(|| !kit.exists() && !logo.exists(), Duration::from_secs(30)).await, "read by no routine any more: the ordinary rule");
    app.shutdown().await;
}
