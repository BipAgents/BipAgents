//! One decision per place, shared by its owner's devices. This setting starts no transport.
use crate::{
    app::AppState,
    profile_files,
    web::{self, ApiResult, HttpError},
};
use axum::{body::Bytes, extract::State, response::Response, routing::get, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fs, io, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    on: bool,
    #[serde(default)]
    once: bool,
}

fn decision(dir: &Path, offer: bool, change: Option<Update>) -> io::Result<Value> {
    fs::create_dir_all(dir)?;
    let _guard = profile_files::lock(dir)?;
    let file = dir.join("sharing.json");
    let mut choice = match fs::read(&file) {
        Ok(data) => Some(serde_json::from_slice::<bool>(&data)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if let Some(update) = change.filter(|u| !u.once || (!offer && choice.is_none())) {
        profile_files::write_atomic_with(&file, &serde_json::to_vec(&update.on)?, 0o600)?;
        choice = Some(update.on);
    }
    Ok(json!({"on":choice.unwrap_or(offer),"ask":!offer && choice.is_none()}))
}

fn answer(state: AppState, change: Option<Update>) -> ApiResult<Response> {
    let dir = super::directory(&state.config());
    decision(&dir, crate::handover::on_offer(), change)
        .map(web::ok)
        .map_err(|_| HttpError::new(500, "could not access the sharing preference"))
}
async fn read(State(state): State<AppState>) -> ApiResult<Response> {
    answer(state, None)
}
async fn write(State(state): State<AppState>, body: Bytes) -> ApiResult<Response> {
    let update =
        serde_json::from_slice(&body).map_err(|_| HttpError::new(422, "expected a boolean sharing decision"))?;
    answer(state, Some(update))
}
pub fn router() -> Router<AppState> {
    Router::new().route("/site-memory/sharing", get(read).put(write))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn home_waits_offer_defaults_on_and_stale_answers_cannot_override_a_choice() {
        for offer in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let get = |change| decision(dir.path(), offer, change).unwrap();
            assert_eq!(get(None), json!({"on":offer,"ask":!offer}));
            assert_eq!(get(Some(Update { on: false, once: true })), json!({"on":offer,"ask":false}));
            get(Some(Update { on: false, once: false }));
            get(Some(Update { on: true, once: true }));
            assert_eq!(get(None), json!({"on":false,"ask":false}));
            get(Some(Update { on: true, once: false }));
            assert_eq!(get(None), json!({"on":true,"ask":false}));
            fs::write(dir.path().join("sharing.json"), b"bad").unwrap();
            assert!(decision(dir.path(), offer, None).is_err());
        }
    }
}
