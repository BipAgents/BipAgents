//! How long the files sent to the agents are kept, the person's choice per place (decided 2026-10-21): 30 days (the
//! default, `[limits] upload_retention_days` until they choose), a year, or always. They count in the place's 5 GB
//! (place_backup.rs: the backups measure them, and uploads are refused once it is full).
//!
//!     GET   /v1/files/settings     {kept_days, choices, used_bytes, measured_at, allowance_bytes}   (kept_days 0:
//!                                  always; used_bytes and measured_at null before the place's first measure;
//!                                  allowance_bytes on the offer only)
//!     (1.2: no choice in the apps any more, Alex 28/11: 30 days for a new place; a year or always, chosen before,
//!     stays: going back to 30 days would erase files)
//!     data_dir/files.json          {"kept_days": N}
//!     data_dir/sent-photos.json    [{agent, path, at}]: the photos sent in a conversation (threads/send.rs
//!                                  `keep_photos`), each erased after `PHOTO_DAYS` unless the Carnet holds it
//!
//! The size comes from the place's last measure (storage_watch.rs, its `received` kind: the same folders), never from a
//! walk of the uploads inside the request: on a full self-install that took longer than the app waits and the row
//! vanished (Alex, 17/11). Before the first measure it is null, and one is asked of the background loop.
//!
//! A photo sent in a conversation and never filed is erased after 30 days whatever the choice (Carnet v2, Alex 9/11):
//! « filed » is a photo the Carnet names (a page holds its file's name) or one under `notebook/` (the Papiers, B3).
//!
//! A file one of the agent's routines reads (paused ones too) stays as long as one cites it ([`cited`]), then follows the
//! rules above (29/12: Support's reply kit, read twice a day, went after 30 days). So does any file a page of the Carnet
//! names, by its stored name.
//! No Python counterpart.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::py;
use crate::web::{self, ApiResult};

static LOCK: Mutex<()> = Mutex::new(());
/// 30 days, a year, always (0).
pub const CHOICES: [i64; 3] = [30, 365, 0];

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("files.json")
}

/// The days the files are kept; 0: they are never deleted.
pub fn kept_days(config: &Config) -> i64 {
    let text = std::fs::read_to_string(path(config)).unwrap_or_default();
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("kept_days").and_then(Value::as_i64))
        .filter(|d| CHOICES.contains(d))
        .unwrap_or(config.limits.upload_retention_days)
}

/// A sent photo never filed is kept this long.
pub const PHOTO_DAYS: f64 = 30.0;

fn photos_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("sent-photos.json")
}

/// The photos noted for a deleted agent (their files went with its folder) (erase.rs).
pub(crate) fn erase(config: &Config, gone: &crate::erase::Gone) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::erase::book(&photos_path(config), gone, &[""], &[])
}

fn photos(config: &Config) -> Vec<Value> {
    std::fs::read_to_string(photos_path(config))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn save_photos(config: &Config, list: &[Value]) -> std::io::Result<()> {
    let file = photos_path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = file.with_extension("tmp");
    py::write_with_mode(&temporary.to_string_lossy(), py::dumps(&json!(list)).as_bytes(), 0o600)?;
    std::fs::rename(&temporary, &file)
}

/// A photo sent to `agent`, kept with its uploads at `path` (the agent's view of it): noted, for `purge_photos`.
pub fn note_photo(config: &Config, agent: &str, path: &str, now: f64) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = photos(config);
    list.push(json!({"agent": agent, "path": path, "at": now.round()}));
    save_photos(config, &list)
}

/// The photo's file on this machine: under the agent's uploads, by its path as the agent sees it.
fn photo_file(config: &Config, agent: &str, path: &str) -> Option<PathBuf> {
    let a = config.agent(Some(agent))?;
    let host = a.upload_dir_host.as_deref().filter(|s| !s.is_empty())?;
    let container = a.upload_dir_container.as_deref().filter(|s| !s.is_empty())?;
    let relative = path.strip_prefix(container)?.trim_start_matches('/');
    let relative = Path::new(relative);
    if relative.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return None;
    }
    Some(Path::new(host).join(relative))
}

/// Whether the Carnet holds the photo: a page names its file, or it is under `notebook/`.
fn filed(config: &Config, file: &Path) -> bool {
    let notebook = crate::notebook::root(config);
    if file.starts_with(&notebook) {
        return true;
    }
    file.file_name().is_some_and(|name| pages(config).contains(&*name.to_string_lossy()))
}

/// Every page of the Carnet, as one text.
fn pages(config: &Config) -> String {
    use crate::notebook::{all_pages, Part};
    [Part::Main, Part::Health].into_iter().flat_map(|part| all_pages(config, part)).map(|(_, page)| page.body + "\n").collect()
}

/// The agent's stored uploads (`<month>/<id12>-<name>`) the Carnet names, or its routines cite, its triggers included: in
/// their words, or in its own skills they name. An error when its routines can't be read now: nothing of its may be purged on it.
pub async fn cited(state: &AppState, agent: &AgentConfig) -> anyhow::Result<HashSet<String>> {
    let config = state.config();
    let mut said = crate::routines::said_by(state, agent).await?;
    let triggers = crate::triggers::snapshot(&config)?.triggers;
    said.extend(triggers.into_iter().filter(|t| t.agent == agent.name).map(|t| t.prompt));
    let agent = agent.clone();
    Ok(tokio::task::spawn_blocking(move || {
        let mut out = cited_in(&config, &agent, said);
        out.extend(in_pages(&config, &agent));
        out
    }).await?)
}

fn in_pages(config: &Config, agent: &AgentConfig) -> Vec<String> {
    let (root, pages) = (agent.upload_dir_host.as_deref().unwrap_or_default(), pages(config));
    crate::sandbox::stored_files(Path::new(root)).into_keys()
        .filter(|file| file.file_name().is_some_and(|name| pages.contains(&*name.to_string_lossy())))
        .map(|file| file.to_string_lossy().into_owned())
        .collect()
}

/// Cited: by its stored name, whatever the folders before it (this machine's, the sandbox's); by the path of its month's
/// folder; or by the name it was sent under, extension included: then only the last one sent under it, so that a
/// common name (« image.jpg ») never keeps them all. The uploads' root alone keeps nothing.
fn cited_in(config: &Config, agent: &AgentConfig, mut said: Vec<String>) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(root) = agent.upload_dir_host.as_deref().filter(|r| !r.is_empty() && !said.is_empty()) else { return out };
    let asked = flat(&said.join("\n"));
    for (skill, folder) in crate::own_skills::folders(&crate::agents_admin::profile_folder(config, agent)) {
        if skill.get("name").and_then(Value::as_str).is_some_and(|name| names(&asked, &flat(name))) {
            said.extend(std::fs::read_to_string(folder.join("SKILL.md")).ok());
        }
    }
    let said = said.join("\n");
    let words = flat(&said);
    let roots: Vec<&str> = [Some(root), agent.upload_dir_container.as_deref()].into_iter().flatten().filter(|r| !r.is_empty()).collect();
    let mut last: HashMap<String, (std::time::SystemTime, String)> = HashMap::new();
    for relative in crate::sandbox::stored_files(Path::new(root)).into_keys() {
        let stored = relative.to_string_lossy().into_owned();
        let Some((month, file)) = stored.split_once('/') else { continue };
        let (id, name) = file.split_at(13); // `<id12>-` (files::STORED_NAME)
        if said.contains(id) || roots.iter().any(|r| names_folder(&said, &py::join(r, month))) {
            out.insert(stored);
        } else if Path::new(name).extension().is_some() && names(&words, &flat(name)) {
            let Ok(at) = Path::new(root).join(&relative).metadata().and_then(|m| m.modified()) else { continue };
            let newest = last.entry(flat(name)).or_insert_with(|| (at, stored.clone()));
            if at > newest.0 {
                *newest = (at, stored);
            }
        }
    }
    out.extend(last.into_values().map(|(_, stored)| stored));
    out
}

/// Words as a stored name is written (`files::sanitize_filename`: « Kit de réponses.md » is `Kit_de_réponses.md`), in
/// lower case.
fn flat(words: &str) -> String {
    let mut out = String::new();
    for c in words.nfc().flat_map(char::to_lowercase) {
        let c = if crate::files::is_safe(c) { c } else { '_' };
        if c != '_' || !out.ends_with('_') {
            out.push(c);
        }
    }
    out
}

fn goes_on(c: char) -> bool {
    c.is_alphanumeric() || c == '-'
}

/// Whether `words` name `name` as a whole (both `flat`), never as the end or the start of a longer one.
fn names(words: &str, name: &str) -> bool {
    words.match_indices(name).any(|(at, _)| {
        !words[..at].ends_with(|c| goes_on(c) || c == '.') && !words[at + name.len()..].starts_with(goes_on)
    })
}

/// Whether `words` name `folder` itself (`/fichiers/2026-11/`, `/fichiers/2026-11/*.md`), not one of its files.
fn names_folder(words: &str, folder: &str) -> bool {
    words.match_indices(folder).any(|(at, _)| !words[at + folder.len()..].trim_start_matches('/').starts_with(goes_on))
}

/// The sent photos older than `PHOTO_DAYS` that neither the Carnet nor a routine holds (`cited`, by agent; an agent
/// missing there: its routines could not be read), erased. Returns how many; the agents whose uploads changed come with
/// them (their sandbox's copy to sync).
pub fn purge_photos(config: &Config, cited: &HashMap<String, HashSet<String>>, now: f64) -> (usize, Vec<String>) {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let list = photos(config);
    let mut kept: Vec<Value> = Vec::new();
    let mut removed = 0;
    let mut agents: Vec<String> = Vec::new();
    for item in list {
        let agent = item.get("agent").and_then(Value::as_str).unwrap_or("").to_string();
        let path = item.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        let at = item.get("at").and_then(Value::as_f64).unwrap_or(now);
        let Some(file) = photo_file(config, &agent, &path).filter(|f| f.is_file()) else { continue };
        if now - at < PHOTO_DAYS * 86400.0 {
            kept.push(item);
            continue;
        }
        if filed(config, &file) {
            continue; // the Carnet's now: no longer followed
        }
        if cited.get(&agent).is_none_or(|c| c.iter().any(|stored| file.ends_with(stored))) {
            kept.push(item);
        } else if std::fs::remove_file(&file).is_ok() {
            removed += 1;
            if !agents.contains(&agent) {
                agents.push(agent);
            }
        } else {
            kept.push(item);
        }
    }
    if let Err(err) = save_photos(config, &kept) {
        tracing::warn!(error = %err, "sent photos' list not saved");
    }
    (removed, agents)
}

/// The body of both routes: the choice, and what the files sent take by the place's last measure (`usage`, None before
/// the first: null); the allowance only on the offer (`offer`: « Ils comptent dans tes 5 Go » nowhere else).
pub fn settings_body(kept_days: i64, usage: Option<&crate::storage_watch::Usage>, offer: bool) -> Value {
    let used = usage.map(|u| u.agents.iter().map(|a| a.kinds.get("received").copied().unwrap_or(0)).sum::<u64>());
    let mut out = json!({"kept_days": kept_days, "choices": CHOICES, "used_bytes": used,
                         "measured_at": usage.map(|u| u.measured_at)});
    if offer {
        out["allowance_bytes"] = json!(crate::place_backup::ALLOWANCE_BYTES);
    }
    out
}

/// Never walks the uploads: the last measure, or none (then one is asked of the background loop).
fn settings(config: &Config) -> Value {
    let usage = crate::storage_watch::last_usage(config);
    if usage.is_none() {
        crate::storage_watch::mark_dirty();
    }
    let backup = crate::place_backup::status(&crate::place_backup::home());
    let offer = backup.get("enabled").map(py::truthy).unwrap_or(false);
    settings_body(kept_days(config), usage.as_ref(), offer)
}

async fn get_settings(State(state): State<AppState>) -> ApiResult<Response> {
    let config = state.config();
    let out = tokio::task::spawn_blocking(move || settings(&config)).await.map_err(anyhow::Error::from)?;
    Ok(web::ok(out))
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new().route("/files/settings", get(get_settings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_kept_and_the_default_from_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        assert_eq!(kept_days(&config), 30);
        std::fs::write(path(&config), r#"{"kept_days": 0}"#).unwrap();
        assert_eq!(kept_days(&config), 0);
        std::fs::write(path(&config), r#"{"kept_days": 12}"#).unwrap(); // not a choice: the default
        assert_eq!(kept_days(&config), 30);
    }

    /// 17/11 (Alex: « Garder les fichiers » vanished on a full self-install): the settings answer at once, the size
    /// from the place's last measure (storage_watch.rs, its `received` kind), never by walking the uploads.
    #[test]
    fn the_settings_answer_from_the_last_measure_without_walking_the_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(uploads.join("2026-11")).unwrap();
        std::fs::write(uploads.join("2026-11").join("a.txt"), b"12345").unwrap();
        config.agents.insert("vie".into(), crate::config::AgentConfig {
            name: "vie".into(),
            upload_dir_host: Some(uploads.to_string_lossy().into_owned()),
            upload_dir_container: Some("/uploads".into()),
            ..Default::default()
        });
        // before any measure: the choice at once, the size unknown
        let first = settings(&config);
        assert_eq!((first["kept_days"].as_i64(), first["choices"].clone()), (Some(30), json!([30, 365, 0])));
        assert!(first["used_bytes"].is_null(), "{first}");
        assert!(first.get("measured_at").is_some_and(Value::is_null), "{first}");
        // measured (every 30 minutes and after a big write)
        crate::storage_watch::usage(&config, true);
        let measured = settings(&config);
        assert_eq!(measured["used_bytes"], json!(5));
        assert!(measured["measured_at"].as_f64().is_some_and(|at| at > 0.0), "{measured}");
        // a file more: still the measure's figure, the request walks nothing
        std::fs::write(uploads.join("2026-11").join("b.bin"), vec![0u8; 1000]).unwrap();
        assert_eq!(settings(&config)["used_bytes"], json!(5));
    }

    /// « Ils comptent dans tes 5 Go » only where there are 5 GB: the offer's places.
    #[test]
    fn the_allowance_only_on_the_offer() {
        let usage = crate::storage_watch::Usage { used: 10, allowance: None, measured_at: 1.0, agents: vec![], other: 10 };
        let home = settings_body(30, Some(&usage), false);
        assert!(home.get("allowance_bytes").is_none(), "{home}");
        assert_eq!(home["used_bytes"], json!(0));
        let offer = settings_body(0, None, true);
        assert_eq!(offer["allowance_bytes"], json!(crate::place_backup::ALLOWANCE_BYTES));
        assert!(offer["used_bytes"].is_null() && offer["measured_at"].is_null(), "{offer}");
    }

    #[test]
    fn a_sent_photo_never_filed_is_erased_after_30_days() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::notebook::tests_config(dir.path());
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(uploads.join("2026-10")).unwrap();
        let agent = "quotidien".to_string();
        config.agents.insert(agent.clone(), crate::config::AgentConfig {
            name: agent.clone(),
            display_name: "Quotidien".into(),
            upload_dir_host: Some(uploads.to_string_lossy().into_owned()),
            upload_dir_container: Some("/uploads".into()),
            ..Default::default()
        });
        let now = 1_800_000_000.0;
        for (name, age) in [("a1-old.jpg", 31.0), ("b2-filed.jpg", 31.0), ("c3-new.jpg", 2.0)] {
            std::fs::write(uploads.join("2026-10").join(name), b"jpg").unwrap();
            note_photo(&config, &agent, &format!("/uploads/2026-10/{name}"), now - age * 86400.0).unwrap();
        }
        let who = crate::notebook::Who::you(&config);
        crate::notebook::note(&config, crate::notebook::Part::Main, "subject", "Maison", "", &["Photo du compteur : b2-filed.jpg".into()], &[], "", "", &who).unwrap();
        let none = HashMap::from([(agent.clone(), HashSet::new())]);
        let (removed, agents) = purge_photos(&config, &none, now);
        assert_eq!((removed, agents), (1, vec![agent.clone()]));
        assert!(!uploads.join("2026-10/a1-old.jpg").exists());
        assert!(uploads.join("2026-10/b2-filed.jpg").exists(), "filed in the Carnet: kept");
        assert!(uploads.join("2026-10/c3-new.jpg").exists(), "2 days old: kept");
        assert_eq!(photos(&config).len(), 1, "only the new one is still followed");
        // a path that leads out of the uploads is never followed
        note_photo(&config, &agent, "/uploads/../etc/passwd", now - 40.0 * 86400.0).unwrap();
        assert_eq!(purge_photos(&config, &none, now).0, 0);
        // read by a routine, or its routines unreadable: kept, still followed
        std::fs::write(uploads.join("2026-10/0123456789ab-logo.png"), b"png").unwrap();
        note_photo(&config, &agent, "/uploads/2026-10/0123456789ab-logo.png", now - 40.0 * 86400.0).unwrap();
        let read = HashMap::from([(agent.clone(), HashSet::from(["2026-10/0123456789ab-logo.png".to_string()]))]);
        assert_eq!(purge_photos(&config, &read, now).0, 0);
        assert_eq!(purge_photos(&config, &HashMap::new(), now).0, 0);
        assert_eq!(purge_photos(&config, &none, now).0, 1);
    }

    #[test]
    fn the_files_a_routine_cites_and_only_them() {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::notebook::tests_config(dir.path());
        let uploads = dir.path().join("uploads");
        let agent = AgentConfig {
            name: "support".into(),
            upload_dir_host: Some(uploads.to_string_lossy().into_owned()),
            upload_dir_container: Some("/fichiers".into()),
            ..Default::default()
        };
        let now = std::time::SystemTime::now();
        for (n, (file, days)) in [
            ("2026-10/0123456789a0-image.jpg", 60),
            ("2026-10/0123456789a1-image.jpg", 50),
            ("2026-10/0123456789a2-Kit_de_réponses.md", 45),
            ("2026-11/0123456789a3-kit.md", 40),
            ("2026-11/0123456789a4-notes", 40),
            ("2026-11/0123456789a5-a.md", 40),
        ].into_iter().enumerate() {
            let path = uploads.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("{n}")).unwrap();
            let at = now - std::time::Duration::from_secs(days * 86400);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        }
        let ids = |said: &str| {
            let mut ids: Vec<String> = cited_in(&config, &agent, vec![said.into()])
                .into_iter().map(|f| f.split_once('/').unwrap().1[11..12].to_string()).collect();
            ids.sort();
            ids.concat()
        };
        // its path as this machine or the sandbox sees it, a copy's, or its stored name alone
        assert_eq!(ids(&format!("Lis {}/2026-11/0123456789a3-kit.md.", uploads.display())), "3");
        assert_eq!(ids("Lis `/fichiers/2026-11/0123456789a4-notes`"), "4");
        assert_eq!(ids("cp /workspace/0123456789a5-a.md"), "5");
        // the name it was sent under, as the person writes it; decomposed accents too
        assert_eq!(ids("Réponds avec le kit de réponses.md, puis résume"), "2");
        assert_eq!(ids("Kit de re\u{301}ponses.md"), "2");
        assert_eq!(ids("Lis /workspace/kit/kit.md."), "3");
        // a common name: the last one sent only; a longer name, a word, a name with no extension: nothing
        assert_eq!(ids("Regarde image.jpg"), "1");
        assert_eq!(ids("Écris mon-kit.md, kit.mdx, data.md et mes notes : image, kit, a"), "");
        // a folder: what it holds; the uploads' root, a month in the words, one of its files: not
        assert_eq!(ids("Lis tout /fichiers/2026-11/"), "345");
        assert_eq!(ids("Lis /fichiers/2026-10/*.md"), "012");
        assert_eq!(ids("Range /fichiers le 2026-11-30, puis /fichiers/2026-11/autre.md"), "");
        assert_eq!(ids(""), "");
        // in a skill of its own the routine names; not in another
        let skill = crate::agents_admin::profile_folder(&config, &agent).join("skills/reponses-support");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: reponses-support\n---\nLis /fichiers/2026-11/0123456789a3-kit.md").unwrap();
        assert_eq!(ids("Utilise ta compétence « reponses-support »."), "3");
        assert_eq!(ids("Réponds au support."), "");

        // the purge leaves it, and the sandbox's copy keeps it
        let volume = dir.path().join("volume");
        crate::sandbox::sync_uploads(&uploads, &volume).unwrap();
        let kept = cited_in(&config, &agent, vec!["0123456789a3-kit.md".into()]);
        assert_eq!(crate::files::purge_uploads(&uploads.to_string_lossy(), 30, None, &kept), 5);
        assert_eq!(crate::sandbox::sync_uploads(&uploads, &volume).unwrap(), (0, 5));
        assert!(uploads.join("2026-11/0123456789a3-kit.md").exists() && volume.join("2026-11/0123456789a3-kit.md").exists());
    }
}
