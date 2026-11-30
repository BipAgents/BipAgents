//! Relecture indépendante de bridge-work-1-2 (29/11) : les trous trouvés dans jobs.rs et config.rs, un test rouge
//! chacun (rouges sur 180e77a68, verts depuis bridge-work-fix-1-2).

mod common;

use bipbridge::config::{parse_config, AgentConfig, Config, SharedConfig};
use bipbridge::hermes::HermesClient;
use bipbridge::jobs::{self, Jobs};
use bipbridge::Dict;
use common::{config_dict, Urls};
use serde_json::{json, Value};
use std::sync::Arc;

fn setup(dir: &std::path::Path) -> (Config, AgentConfig) {
    let mut dict = config_dict(dir, &Urls::default());
    // a Hermes nobody answers: these tests never need it
    dict["agents"]["coach"] = json!({"display_name": "Coach", "hermes_url": "http://127.0.0.1:9/p/coach", "hermes_key": "k"});
    let config = parse_config(&dict, None).unwrap();
    let agent = config.agent(Some("coach")).unwrap().clone();
    (config, agent)
}

fn job(id: &str, state: &str, extra: Value) -> Dict {
    let mut job = json!({"id": id, "kind": "task", "agent": "coach", "title": "Trier les mails",
                         "prompt": "Trie mes mails de la banque de 2025.", "state": state, "created": 1.0,
                         "tokens": {"input": 0, "output": 0, "cached": 0}, "budget_eur": 0.2});
    for (k, v) in extra.as_object().unwrap() {
        job[k] = v.clone();
    }
    job.as_object().unwrap().clone()
}

/// Migration (5) : une tâche 1.1 en pause pour une autre raison que son budget (la pause de la personne « stopped »,
/// « time », « loop », « interrupted ») reste « paused » pour toujours en 1.2 : plus aucune route ni écran ne la
/// reprend, `resume_after_*` ne prend que les attentes, et `same_task` la compte « en cours » : le même travail
/// demandé à nouveau est refusé (« Already under way »). Son navigateur à elle (une copie des connexions) reste aussi :
/// `sweep_task_browsers` ne retire que ceux des tâches finies.
#[test]
fn old_paused_tasks_end_with_the_migration() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _) = setup(dir.path());
    for (n, reason) in ["stopped", "time", "loop", "interrupted"].iter().enumerate() {
        let mut one = job(&format!("t00000000000{n}"), "paused", json!({"reason": reason}));
        one.insert("prompt".into(), json!(format!("Trie mes mails de la banque de 202{n}.")));
        jobs::save(&config, &one).unwrap();
    }
    jobs::forget_shown_tasks(&config);
    let left: Vec<(String, String)> = jobs::tasks(&config)
        .iter()
        .filter(|j| j["state"] == "paused")
        .map(|j| (j["id"].as_str().unwrap().into(), j["reason"].as_str().unwrap_or("").into()))
        .collect();
    assert!(left.is_empty(), "1.1 tasks paused for good in 1.2: {left:?}");
    assert_eq!(jobs::same_task(&config, "coach", "Trie mes mails de la banque de 2020."), None,
               "an old paused task blocks the same work asked again");
}

/// Le stop (2) : une tâche que la place arrête pour la faire attendre (« stopping » pour la place, le crédit, un
/// déménagement) quand la personne touche stop n'est pas prise par `stop_launched` (`_ => continue`) : elle finit
/// « paused » (`ended`, raison d'attente) puis repart toute seule (`resume_after_space`…), derrière le stop.
#[tokio::test]
async fn a_stop_while_the_place_pauses_a_task_wins() {
    let dir = tempfile::tempdir().unwrap();
    let (config, agent) = setup(dir.path());
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None));
    let one = job("t0000000000a1", "stopping", json!({"stopping": "space", "stop_asked": 1.0, "run_id": "r1",
                                                     "session_id": "task_s", "from_session": "api_c"}));
    jobs::save(&config, &one).unwrap();
    let stopped = board.stop_launched(&agent, &["api_c".to_string()], false).await;
    let kept = jobs::load(&config, "t0000000000a1").unwrap();
    assert_eq!((stopped, kept["stopping"].as_str()), (1, Some("stopped")),
               "the person's stop lost to the place's pause: {kept:?}");
}

/// La même course au départ : une tâche « new » (son `launch` attend encore Hermes) n'est pas prise non plus ; elle
/// sera « running » juste après le stop.
#[tokio::test]
async fn a_stop_while_a_task_starts_wins() {
    let dir = tempfile::tempdir().unwrap();
    let (config, agent) = setup(dir.path());
    let board = Arc::new(Jobs::new(SharedConfig::new(config.clone()), HermesClient::new(reqwest::Client::new()), None, None, None));
    jobs::save(&config, &job("t0000000000b1", "new", json!({"from_session": "api_c"}))).unwrap();
    assert_eq!(board.stop_launched(&agent, &["api_c".to_string()], false).await, 1, "a task starting now escapes the stop");
}

/// Migration (« on garde ce qui protège ») : qui héberge et avait baissé `[jobs] direct_budget_eur` (0,05 €) se
/// retrouve sans le dire à `limit_eur` 1 € (5 € chez soi) : l'ancienne clé est ignorée en silence.
#[test]
fn a_lower_old_budget_is_kept_as_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut dict = config_dict(dir.path(), &Urls::default());
    dict["jobs"] = json!({"direct_budget_eur": 0.05});
    let config = parse_config(&dict, None).unwrap();
    assert!(config.jobs.limit_eur <= 0.05, "limit_eur {} after direct_budget_eur 0.05", config.jobs.limit_eur);
}
