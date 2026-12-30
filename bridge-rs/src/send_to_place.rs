//! « Passer à l'offre » from the phone: this computer sends its agents to the person's place of the all-included offer
//! by itself, with the one-time code the app asked that place for (place_import.rs). The sending is the installer's
//! (installer/bipinstall/to_place.py `send`), straight from here to the place; the bridge only starts it and says how
//! it goes. It stops this bridge for the copy: it runs in a unit of its own, and whatever ends it early starts the
//! agents again here.
//!
//!     GET    /v1/send           {state: none | preparing | copying | sending | importing | done | failed, percent?, error?, reason?}
//!     GET    /v1/send?plan=1    the same, and what would go or stay: {plan: {agents, left_out, left_out_code, own_hermes}}
//!     POST   /v1/send           {address, code}  ->  202, or 409 while one runs
//!     DELETE /v1/send           called off while `preparing` (nothing stopped yet), or a finished one's result cleared
//!
//! Behind the bridge key or a device's, as everything that administers this computer; 404 on a place of the offer.
//!
//!     ~/.local/state/bipagents/send.json, send.lock    where it is (written by the installer), and held while it runs

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::browsers::pyx;
use crate::place_import::{self, ALPHABET, CODE_LENGTH};
use crate::web::{self, ApiResult, HttpError, JsonObject, QueryMap};
use crate::Dict;

const FILE: &str = ".local/state/bipagents/send.json";
/// The installer takes the lock within that long.
const START_SECONDS: f64 = 60.0;

static CHANGE: Mutex<()> = Mutex::new(());

fn write(path: &Path, value: &Value) -> ApiResult<()> {
    let (folder, tmp) = (path.parent().unwrap_or(path), path.with_extension("tmp"));
    crate::py::makedirs(&folder.to_string_lossy(), 0o700).map_err(anyhow::Error::from)?;
    crate::py::write_with_mode(&tmp.to_string_lossy(), value.to_string().as_bytes(), 0o600)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(anyhow::Error::from)?;
    Ok(())
}

fn ended(state: &str) -> bool {
    matches!(state, "none" | "done" | "failed")
}

/// Where the send is. One that nothing runs any more (this computer restarted in the middle: its agents started with
/// it) is over, and the copy it left goes.
fn now(home: &Path) -> ApiResult<Dict> {
    let path = home.join(FILE);
    let mut at: Dict = std::fs::read(&path).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let state = at.get("state").and_then(Value::as_str).unwrap_or("none").to_string();
    let old = crate::py::wall_clock()() - at.get("at").and_then(Value::as_f64).unwrap_or(0.0) > START_SECONDS;
    let runs = || std::fs::File::open(path.with_extension("lock")).is_ok_and(|f| f.try_lock().is_err());
    if !ended(&state) && old && !runs() {
        let gone = json!({"state": "failed", "reason": "interrupted", "error": "It stopped half-way (this computer restarted?)."});
        write(&path, &gone)?;
        for entry in std::fs::read_dir(home).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(".bipagents-send-") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        return Ok(gone.as_object().cloned().unwrap_or_default());
    }
    at.retain(|k, _| matches!(k.as_str(), "error" | "reason" | "percent"));
    at.insert("state".into(), json!(state));
    Ok(at)
}

fn home(state: &AppState) -> ApiResult<PathBuf> {
    if state.config().cloud {
        return Err(HttpError::new(404, "not found"));
    }
    Ok(pyx::home())
}

/// What the installer would send and leave (`send --plan`).
async fn plan() -> ApiResult<Value> {
    let (repo, python) = place_import::repo_and_python();
    let mut command = tokio::process::Command::new(python);
    command.args(["-m", "bipinstall", "send", "--plan", "--config", &crate::config::config_path()]);
    command.env("PYTHONPATH", repo.join("installer")).current_dir(repo).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(60), command.stdin(std::process::Stdio::null()).output()).await;
    match out {
        Ok(Ok(out)) if out.status.success() => Ok(serde_json::from_slice(&out.stdout).map_err(anyhow::Error::from)?),
        _ => Err(HttpError::new(503, "what would go can't be read now")),
    }
}

async fn status(State(state): State<AppState>, q: QueryMap) -> ApiResult<Response> {
    let mut at = now(&home(&state)?)?;
    if q.get("plan").is_some() {
        at.insert("plan".into(), plan().await?);
    }
    Ok(web::ok(Value::Object(at)))
}

/// The code goes on the installer's input: never in its arguments, a log or a file.
fn launch(run: &str, address: &str, code: &str) -> std::io::Result<()> {
    let python = place_import::repo_and_python().1;
    // however it ends, killed too: agents stopped for the copy start again, unless the place has them
    let back = format!("--property=ExecStopPost=\"{python}\" -m bipinstall send --back");
    let mut command = place_import::installer_command(&format!("bipagents-send-{run}"), &["--pipe", &back]);
    command.args(["send", address, "--from-app", run, "--config", &crate::config::config_path()]);
    let (input, mut ours) = std::io::pipe()?;
    ours.write_all(format!("{code}\n").as_bytes())?;
    command.stdin(input);
    place_import::spawn_detached(command)
}

async fn start(State(state): State<AppState>, JsonObject(body): JsonObject) -> ApiResult<Response> {
    let home = home(&state)?;
    let text = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (address, code) = (text("address"), text("code").to_uppercase().replace('-', ""));
    if code.chars().count() != CODE_LENGTH || !code.chars().all(|c| ALPHABET.contains(c)) {
        return Err(HttpError::new(400, "this code isn't whole"));
    }
    let named = |c: char| c.is_ascii_alphanumeric() || ".:-".contains(c);
    if address.is_empty() || address.len() > 255 || address.starts_with('-') || !address.chars().all(named) {
        return Err(HttpError::new(400, "this isn't a place's address"));
    }
    let _guard = CHANGE.lock().unwrap_or_else(|e| e.into_inner());
    if !ended(now(&home)?["state"].as_str().unwrap_or("none")) {
        return Err(HttpError::new(409, "a send is already under way"));
    }
    let (path, run) = (home.join(FILE), crate::py::uuid4_hex()[..12].to_string());
    write(&path, &json!({"id": run, "state": "preparing", "at": crate::py::wall_clock()()}))?;
    if let Err(error) = launch(&run, &address, &code) {
        let _ = std::fs::remove_file(&path);
        return Err(anyhow::Error::from(error).into());
    }
    tracing::info!("the agents' send to a place asked");
    Ok(web::json_response(202, &json!({"state": "preparing"})))
}

async fn call_off(State(state): State<AppState>) -> ApiResult<Response> {
    let home = home(&state)?;
    let _guard = CHANGE.lock().unwrap_or_else(|e| e.into_inner());
    let at = now(&home)?;
    let at = at["state"].as_str().unwrap_or("none");
    if !ended(at) && at != "preparing" {
        return Err(HttpError::new(409, "it can't be called off here any more"));
    }
    let _ = std::fs::remove_file(home.join(FILE)); // the installer looks before it stops anything
    Ok(web::no_content())
}

/// Mounted under /v1 with the bridge key.
pub fn router() -> Router<AppState> {
    Router::new().route("/send", get(status).post(start).delete(call_off))
}
