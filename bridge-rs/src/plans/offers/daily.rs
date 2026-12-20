//! One clock for the whole place. An offer, its slot and the response to it
//! are committed in the same offers.json transaction, regardless of device.
use super::*;
use chrono::NaiveDate;

pub(crate) mod discoveries;
mod subjects;
pub use subjects::Subject;

pub const REVIEW_HOUR: u32 = 17;
const DAY_LIMIT: usize = 1;
const NOTICE_GAP: f64 = 60.;
const WEEK: i64 = 7;
const START: usize = 3;
const FLOOR: usize = 1;
const RISE: usize = 1;
const SLOW_AFTER: usize = 2;
const PAUSE_AFTER: usize = 3;
const PAUSE_DAYS: i64 = WEEK;
const RESPONSE_SECONDS: f64 = DAY;
const MAX_TOPIC_WORDS: usize = 12;
const HISTORY_LIMIT: usize = 64;
const REPEATED: usize = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Request {
    agent: String,
    at: f64,
    words: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Receipt {
    id: String,
    at: f64,
    until: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pace {
    stopped: bool,
    recent: Vec<Request>,
    interests: Vec<Request>,
    limit: usize,
    ignored: usize,
    misses: usize,
    last_notice: f64,
    deadline_day: Option<String>,
    change_day: Option<String>,
    resume: f64,
    days: Vec<f64>,
    last: Option<Receipt>,
    pub opportunities: u64,
    pub declines: u64,
    pub deliveries: u64,
    pub alerts: u64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            recent: vec![],
            interests: vec![],
            stopped: false,
            limit: START,
            ignored: 0,
            misses: 0,
            last_notice: 0.,
            deadline_day: None,
            change_day: None,
            resume: 0.,
            days: vec![],
            last: None,
            opportunities: 0,
            declines: 0,
            deliveries: 0,
            alerts: 0,
        }
    }
}

impl Pace {
    pub(crate) fn withdraw(&mut self, id: &str) {
        if self.last.as_ref().is_some_and(|r| r.id == id) {
            self.last = None;
        }
    }

    fn take_notice(&mut self, now: f64) -> bool {
        if now - self.last_notice < NOTICE_GAP {
            return false;
        }
        self.last_notice = now;
        true
    }

    fn settle(&mut self, now: f64) {
        if let Some(last) = self.last.as_ref().filter(|r| r.until <= now) {
            self.ignored += 1;
            self.misses += 1;
            if self.misses >= SLOW_AFTER {
                self.limit = FLOOR;
            }
            if self.ignored >= PAUSE_AFTER {
                self.resume = last.until + PAUSE_DAYS as f64 * DAY;
                self.ignored = 0;
            }
            self.last = None;
        }
    }

    fn room(&mut self, today: NaiveDate, zone: Tz, now: f64) -> bool {
        self.settle(now);
        if now - self.last_notice < NOTICE_GAP {
            return false;
        }
        self.days.retain(|at| day_of(zone, *at).is_some_and(|d| (today - d).num_days() < WEEK));
        !self.stopped
            && self.resume <= now
            && self.last.is_none()
            && self.days.len() < self.limit
            && self.days.iter().filter(|at| day_of(zone, **at) == Some(today)).count() < DAY_LIMIT
    }

    pub fn available(&self, zone: Tz, now: f64) -> bool {
        day_of(zone, now).is_some_and(|d| self.clone().room(d, zone, now))
    }

    fn record(&mut self, receipt: Receipt, zone: Tz) -> bool {
        let Some(today) = day_of(zone, receipt.at) else { return false };
        if !self.room(today, zone, receipt.at) {
            return false;
        }
        self.days.push(receipt.at);
        // Information uses a slot, but never opens a response window.
        self.last = (receipt.until > receipt.at).then_some(receipt);
        self.deliveries += 1;
        true
    }

    pub(super) fn answer(&mut self, id: &str, yes: bool) {
        if self.last.as_ref().is_none_or(|r| r.id != id) {
            return;
        }
        self.last = None;
        self.ignored = 0;
        if yes {
            self.misses = 0;
            self.limit = (self.limit + RISE).min(WEEK as usize * DAY_LIMIT);
        } else {
            self.declines += 1;
            self.misses += 1;
            if self.misses >= SLOW_AFTER {
                self.limit = FLOOR;
            }
        }
    }
}

// Keep only keyed terms for recurring requests. Use whole
// words, with common equivalents and inflections, never a substring.
fn terms(key: &WordKey, text: &str) -> Vec<String> {
    folded(&crate::tools_knowledge::spaced_punctuation(text))
        .split_whitespace()
        .filter(|w| {
            !matches!(
                *w,
                "le" | "la" | "les" | "des" | "de" | "du" | "un" | "une" | "l" | "d" | "the" | "of" | "a" | "about"
            )
        })
        .map(|w| {
            print(
                key,
                &[
                    "daily",
                    match w {
                        "football" | "foot" | "soccer" | "futbol" | "fussball" | "ligue1" | "psg" => "football",
                        "meteo" | "weather" | "previsions" | "wetter" => "weather",
                        "bicyclette" | "velo" | "cyclisme" | "bike" => "velo",
                        _ => stem(w),
                    },
                ],
            )
        })
        .collect()
}

pub(super) fn excludes(s: &Store, o: &Offer) -> bool {
    o.idea && s.daily.stopped
}

pub(super) fn admit(s: &mut Store, o: &Offer, zone: Tz, now: f64) -> Result<(), String> {
    if excludes(s, o) {
        return Err("Not done: the person disabled these suggestions.".into());
    }
    if o.idea {
        if Subject::card(&s.key, o).recent(s, now) {
            return Err("Already suggested in the last 14 days.".into());
        }
        let receipt = Receipt { id: o.id.clone(), at: now, until: o.expires.min(now + RESPONSE_SECONDS) };
        if !s.daily.record(receipt, zone) {
            return Err("No room for another idea.".into());
        }
        s.daily.last_notice = now;
        s.daily.opportunities += 1;
    }
    Ok(())
}

/// Only a final answer shown in a personal conversation can use this slot.
pub(crate) fn mentioned(c: &Config, now: f64) {
    let _ = try_change(c, |s| {
        let receipt = Receipt { id: py::uuid4_hex(), at: now, until: now };
        if s.daily.record(receipt, person_zone(c)) {
            s.daily.opportunities += 1;
        }
    });
}

pub fn busy(state: &AppState) -> bool {
    let c = state.config();
    state.hub.any_running()
        || !crate::urgent_pay::pending_items(&c, None).is_empty()
        || !state.hub.pending_approvals(None).is_empty()
        || c.agents.keys().any(|a| crate::card_pay::in_progress(a) || crate::urgent_pay::rehearsing(a))
        || crate::jobs::tasks(&c).iter().any(|job| {
            matches!(job.get("state").and_then(Value::as_str), Some("running" | "stopping" | "new" | "paused"))
        })
}

/// Receipts for accepted plans always reach the conversation. Adjacent
/// updates share one notification, even across different agents.
pub(crate) fn plan_notice(config: &Config, now: f64) -> bool {
    try_change(config, |s| s.daily.take_notice(now)).unwrap_or(false)
}

pub fn notice(lang: &str) -> &'static str {
    match lang {
        "fr" => "Du nouveau dans ta discussion",
        "de" => "Neues in deinem Chat",
        "es" => "Hay novedades en tu conversación",
        _ => "An update in your chat",
    }
}

pub fn help(lang: &str) -> String {
    match lang {
        "fr" => "Au plus une idée par jour. Pour arrêter, dis « Arrête les idées du jour ».",
        "de" => "Höchstens eine Idee pro Tag. Zum Abschalten sag „Hör auf mit den Tagesideen“.",
        "es" => "Una idea al día como máximo. Para parar, di «Deja las ideas del día».",
        _ => "At most one idea a day. To turn them off, say “Stop daily ideas”.",
    }
    .into()
}

enum Command {
    Stop,
    Resume,
}

// High confidence shortcuts also work offline. Everything else goes through
// the conversation's language model and the same preference transaction.
fn command(text: &str) -> Option<Command> {
    if text.contains(['?', '\n', '"', '«', '»', '“', '”']) {
        return None;
    }
    let raw = folded(&crate::tools_knowledge::spaced_punctuation(text));
    let mut line = raw.as_str();
    for _ in 0..4 {
        for polite in [
            "merci",
            "stp",
            "svp",
            "s il te plait",
            "s il vous plait",
            "please",
            "thanks",
            "bitte",
            "danke",
            "por favor",
            "gracias",
            "peux tu",
            "could you",
            "can you",
        ] {
            line = line.strip_prefix(&format!("{polite} ")).unwrap_or(line);
            line = line.strip_suffix(&format!(" {polite}")).unwrap_or(line);
        }
    }
    for prefix in [
        "arrete ",
        "arretez ",
        "stop ",
        "desactive ",
        "coupe ",
        "turn off ",
        "disable ",
        "stop sending me ",
        "hor auf mit ",
        "deja ",
        "desactiva ",
        "reprends ",
        "reactive ",
        "resume ",
        "turn on ",
        "enable ",
        "activa ",
    ] {
        if let Some(object) = line.strip_prefix(prefix) {
            let object = object
                .split_whitespace()
                .filter(|w| {
                    !matches!(
                        *w,
                        "d" | "de" | "des" | "les" | "tes" | "aux" | "the" | "your" | "den" | "las" | "tus" | "bitte"
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            if matches!(
                object.as_str(),
                "idees du jour"
                    | "idees quotidiennes"
                    | "daily ideas"
                    | "daily suggestions"
                    | "tagesideen"
                    | "tagesideen mehr"
                    | "taglichen ideen"
                    | "ideas del dia"
                    | "ideas diarias"
            ) {
                return Some(
                    if matches!(prefix, "reprends " | "reactive " | "resume " | "turn on " | "enable " | "activa ") {
                        Command::Resume
                    } else {
                        Command::Stop
                    },
                );
            }
        }
    }
    None
}

pub fn enabled(config: &Config) -> Option<bool> {
    let s = load(config);
    (s.doubt == Doubt::None).then_some(!s.daily.stopped)
}

pub fn set_enabled(config: &Config, enabled: bool) -> bool {
    try_change(config, |s| {
        if s.doubt != Doubt::None {
            return false;
        }
        s.daily.stopped = !enabled;
        if !enabled {
            s.daily.recent.clear();
            s.daily.interests.clear();
            s.daily.last = None;
            s.offers.retain(|o| !o.idea);
        }
        true
    })
    .unwrap_or(false)
}

pub fn status(lang: &str, enabled: Option<bool>) -> &'static str {
    match (lang, enabled) {
        ("fr", Some(true)) => "Les idées du jour sont activées.",
        ("fr", Some(false)) => "Les idées du jour sont désactivées.",
        ("de", Some(true)) => "Die Tagesideen sind eingeschaltet.",
        ("de", Some(false)) => "Die Tagesideen sind ausgeschaltet.",
        ("es", Some(true)) => "Las ideas del día están activadas.",
        ("es", Some(false)) => "Las ideas del día están desactivadas.",
        (_, Some(true)) => "Daily ideas are on.",
        (_, Some(false)) => "Daily ideas are off.",
        ("fr", None) => "Je n’ai pas pu enregistrer ce choix.",
        ("de", None) => "Ich konnte das nicht speichern.",
        ("es", None) => "No pude guardarlo.",
        (_, None) => "I couldn’t save that.",
    }
}

pub const TOOL: &str = "daily_ideas_settings";
pub fn tool() -> Value {
    json!({"name": TOOL, "description": "When the person dislikes daily ideas in any wording, call offer_stop silently, without a preamble. It asks Yes/No for all agents. Use resume only on explicit request. Never for ordinary topics, tone, language or quotes. Never promise a change before confirmation.",
        "inputSchema":{"type":"object","properties":{
            "action":{"type":"string","enum":["offer_stop","resume"]}
        },"required":["action"],"additionalProperties":false}})
}

pub fn question(lang: &str) -> (&'static str, &'static str, &'static str) {
    match lang {
        "fr" => ("Je désactive les idées du jour pour tous tes Bips ?", "Oui", "Non"),
        "de" => ("Soll ich die Tagesideen für alle deine Bips ausschalten?", "Ja", "Nein"),
        "es" => ("¿Desactivo las ideas del día para todos tus Bips?", "Sí", "No"),
        _ => ("Turn off daily ideas for all your Bips?", "Yes", "No"),
    }
}

pub fn on_message(config: &Config, text: &str) -> Option<String> {
    let enabled = matches!(command(text)?, Command::Resume);
    set_enabled(config, enabled).then(|| {
        format!(
            "<!--bip:ideas\nDaily ideas already switched {}. Acknowledge briefly. Do not ask again.\n-->",
            if enabled { "on" } else { "off" }
        )
    })
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Fact {
    Idea,
    Reading,
    Deadline { tomorrow: bool },
    Change,
}

/// Only source-verified text comes through here. A stable outbox id protects
/// against retries after a restart. No other agent gets to read the words.
pub(crate) async fn fact(
    state: &AppState,
    agent: &AgentConfig,
    identity: &str,
    text: &str,
    topic: &str,
    kind: Fact,
    current: impl Fn(&Config) -> bool,
) -> bool {
    let alert = matches!(kind, Fact::Change | Fact::Deadline { tomorrow: true });
    let pipe = Pipeline::of(state);
    let mut session = pipe.tip(agent, "main").await;
    if session == "main" {
        session.clear();
    }
    let c = state.config();
    let now = py::time_time();
    if !crate::plans::sources::may(&c, &agent.name)
        || crate::plans::sources::seen_by_others(&c, &agent.name, &session)
        || !current(&c)
        || (!alert && busy(state))
    {
        return false;
    }
    let zone = person_zone(&c);
    if !alert {
        let o = Offer {
            idea: true,
            agent: agent.name.clone(),
            about: topic.into(),
            label: text.into(),
            kind: "fact".into(),
            direct: true,
            ..Offer::default()
        };
        if rule_refusal(&load(&c), &o, now).is_some() || already_has(&c, &o, now) {
            return false;
        }
    }
    let Some(today) = day_of(zone, now) else { return false };
    let date = today.to_string();
    let allowed = |s: &Store| {
        s.doubt == Doubt::None
            && !s.daily.stopped
            && (kind == Fact::Change || now - s.daily.last_notice >= NOTICE_GAP)
            && match kind {
                Fact::Change => s.daily.change_day.as_deref() != Some(&date),
                Fact::Deadline { .. } => s.daily.deadline_day.as_deref() != Some(&date),
                Fact::Idea | Fact::Reading => true,
            }
    };
    let before = load(&c);
    if !allowed(&before) || crate::threads::lab::automation::admit(state, agent).await.is_err() {
        return false;
    }
    if !current(&state.config()) {
        return false;
    }
    let claim = try_change(&c, |s| {
        if !allowed(s) {
            return None;
        }
        let id = format!("daily:{}", print(&s.key, &[identity]));
        // Only web readings can repeat a subject under different wording.
        // Local ideas use the sentence and reminders use the event ID.
        let daily_subject = (kind == Fact::Reading).then(|| Subject::new(&s.key, topic));
        if s.same.iter().any(|p| p.print == id && now - p.at < SAME_DAYS * DAY)
            || daily_subject.as_ref().is_some_and(|subject| subject.recent(s, now))
        {
            return None;
        }
        if !alert {
            let receipt = Receipt { id: id.clone(), at: now, until: now };
            if !s.daily.record(receipt, zone) {
                return None;
            }
        }
        match kind {
            Fact::Change => s.daily.change_day = Some(date.clone()),
            Fact::Deadline { .. } => s.daily.deadline_day = Some(date.clone()),
            Fact::Idea | Fact::Reading => {}
        }
        let notify = s.daily.take_notice(now);
        s.same.push(Print { agent: agent.name.clone(), at: now, print: id.clone(), daily_subject, ..Print::default() });
        s.daily.opportunities += 1;
        if alert {
            s.daily.alerts += 1;
        }
        Some((id, notify))
    });
    let Ok(Some((key, notify))) = claim else { return false };
    let sent = pipe
        .deliver(&crate::background_turn::Delivery {
            agent: agent.clone(),
            session,
            key: key.clone(),
            title: String::new(),
            text: text.to_owned(),
            as_written: false,
            seen: false,
            run_id: None,
            notify,
            files: vec![],
        })
        .await;
    if !sent {
        let _ = try_change(&c, |s| {
            s.same.retain(|p| p.print != key);
            if notify && s.daily.last_notice == now {
                s.daily.last_notice = before.daily.last_notice;
            }
            match kind {
                Fact::Change if s.daily.change_day.as_deref() == Some(&date) => s.daily.change_day = None,
                Fact::Deadline { .. } if s.daily.deadline_day.as_deref() == Some(&date) => s.daily.deadline_day = None,
                _ => {}
            }
            if alert {
                s.daily.alerts = s.daily.alerts.saturating_sub(1);
            } else {
                s.daily.days.retain(|at| *at != now);
                s.daily.deliveries = s.daily.deliveries.saturating_sub(1);
            }
        });
    }
    sent
}

pub(crate) fn is_command(line: &str) -> bool {
    command(line).is_some()
}

// Only requests that passed the privacy filter are compared, and only
// within the same agent. Do not retain source sentences or assistant turns.
fn significant(key: &WordKey, text: &str) -> Vec<String> {
    let line = folded(text)
        .split_whitespace()
        .filter(|w| w.len() >= 3 && !NOT_ABOUT.contains(w))
        .take(MAX_TOPIC_WORDS)
        .collect::<Vec<_>>()
        .join(" ");
    terms(key, &line)
}

pub(crate) fn remember_requests(c: &Config, agent: &str, conversations: &[(String, Vec<String>)], now: f64) {
    if conversations.is_empty() {
        return;
    }
    let _ = try_change(c, |s| {
        if s.daily.stopped || s.doubt != Doubt::None {
            return;
        }
        s.daily.recent.retain(|r| now - r.at < WEEK as f64 * DAY);
        for line in conversations.iter().flat_map(|(_, lines)| lines) {
            let words = significant(&s.key, line);
            if !words.is_empty() {
                s.daily.recent.push(Request { agent: agent.into(), at: now, words });
            }
        }
        let excess = s.daily.recent.len().saturating_sub(HISTORY_LIMIT);
        s.daily.recent.drain(..excess);
    });
}

pub(crate) fn repeated(store: &Store, agent: &str, line: &str, now: f64) -> bool {
    let anchor = significant(&store.key, line);
    store
        .daily
        .recent
        .iter()
        .filter(|r| r.agent == agent && now - r.at < WEEK as f64 * DAY && r.words.iter().any(|w| anchor.contains(w)))
        .count()
        >= REPEATED
}

pub(crate) fn supported(config: &Config, offer: &Offer, conversations: &[(String, Vec<String>)]) -> bool {
    let store = load(config);
    let anchor = terms(&store.key, &offer.about);
    let related = |line: &str| terms(&store.key, line).iter().any(|w| anchor.contains(w));
    let repeated = conversations.iter().flat_map(|(_, lines)| lines).any(|l| related(l))
        && repeated(&store, &offer.agent, &offer.about, offer.made);
    for u in &offer.uses {
        let tool = u["tool"].as_str().unwrap_or_default();
        if (u.get("routine").is_some() || tool == crate::connectors::REGISTER || tool == crate::guide::PROPOSE_AGENT)
            && !repeated
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    const ZONE: Tz = chrono_tz::Europe::Paris;

    fn fixture() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Config::with_key("test");
        c.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().to_string();
        c.hermes.home = dir.path().join("hermes").to_string_lossy().to_string();
        c.hermes.hub_url = "http://127.0.0.1:1".into();
        c.outbox.audio_max_chars = 0;
        std::fs::create_dir_all(&c.hermes.home).unwrap();
        std::fs::write(
            dir.path().join("hermes/config.yaml"),
            "model:\n  provider: lmstudio\n  base_url: http://127.0.0.1:1/v1\n  default: local\n",
        )
        .unwrap();
        for name in ["vie", "bip"] {
            c.agents.insert(
                name.into(),
                AgentConfig { name: name.into(), display_name: name.into(), ..Default::default() },
            );
        }
        crate::dates::change(&c, |p| {
            p.time_zone = "Europe/Paris".into();
            p.routines = p.time_zone.clone();
        })
        .unwrap();
        (dir, c)
    }

    fn card(agent: &str, topic: &str, now: f64) -> Offer {
        Offer {
            agent: agent.into(),
            id: py::uuid4_hex(),
            about: topic.into(),
            label: format!("Je prépare {topic} ?"),
            prompt: format!("Préparer {topic}"),
            kind: "page".into(),
            made: now,
            expires: now + DAY,
            idea: true,
            ..Offer::default()
        }
    }

    #[tokio::test]
    async fn local_ideas_repeat_only_the_same_sentence_and_reminders_only_the_same_event() {
        let day = ZONE.with_ymd_and_hms(2026, 12, 14, 17, 5, 0).unwrap().timestamp() as f64;
        let local = |kind: &str, text: &str| (format!("{kind}:{text}"), text.to_owned(), kind.to_owned());
        let reminder = |id: &str, title: &str| {
            (format!("calendar:phone:{id}"), format!("« {title} » est prévu demain à 10:00 · Cabinet."), title.to_owned())
        };
        for (first, second, gap) in [
            (
                local("conflict", "Demain, ta réunion se termine à 11 h 30 et ton cours commence à 11 h."),
                local("conflict", "Demain, ton entretien se termine à 15 h 30 et ton atelier commence à 15 h."),
                3.,
            ),
            (
                local("reference", "Pour ta retouche, tu avais noté la peinture « Blanc cassé 12 »."),
                local("reference", "Pour ta retouche, tu avais noté la peinture « Vert sauge 40 »."),
                3.,
            ),
            (reminder("a", "Rendez-vous médecin Léa"), reminder("b", "Rendez-vous médecin Tom"), 3.),
            (reminder("a", "Réunion de travail lundi"), reminder("b", "Réunion de travail jeudi"), 3.),
            (reminder("a", "Cours de yoga"), reminder("b", "Cours de yoga"), 7.),
        ] {
            let (_dir, c) = fixture();
            let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
            let agent = &c.agents["vie"];
            let send = async |at, (id, text, topic): &(String, String, String)| {
                py::TEST_TIME.scope(at, fact(&state, agent, id, text, topic, Fact::Idea, |_| true)).await
            };
            assert!(send(day, &first).await, "{first:?}");
            let later = day + gap * DAY;
            assert!(!send(later, &first).await, "{first:?}");
            assert!(send(later, &second).await, "{second:?}");
            state.outbox.close().await;
        }
    }

    #[tokio::test]
    async fn web_readings_still_reject_a_reworded_subject_from_another_source() {
        let (_dir, c) = fixture();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let agent = &c.agents["vie"];
        let day = ZONE.with_ymd_and_hms(2026, 12, 14, 17, 5, 0).unwrap().timestamp() as f64;
        let read = async |at, id: &str, topic: &str| {
            py::TEST_TIME.scope(at, fact(&state, agent, id, topic, topic, Fact::Reading, |_| true)).await
        };
        assert!(read(day, "reading:a", "Le LOU reçoit Toulon à Gerland").await);
        assert!(!read(day + 3. * DAY, "reading:b", "Toulon affronte le LOU").await);
        assert!(read(day + 3. * DAY, "reading:c", "Concert au Transbordeur").await);
        state.outbox.close().await;
    }

    #[test]
    fn distinct_appointment_titles_are_admitted_but_repeated_titles_and_ids_are_not() {
        let now = py::time_time();
        for (first, second) in [
            ("Réunion parents d’élèves", "Réunion syndic"),
            ("Rendez-vous dentiste", "Rendez-vous banque"),
            ("Réunion de travail lundi", "Réunion de travail jeudi"),
        ] {
            let (_dir, c) = fixture();
            let appointment = |id: &str, title: &str, at: f64| {
                let hint = crate::plans::sources::Hint {
                    agent: "vie".into(),
                    source: "calendar".into(),
                    key: format!("calendar:phone:{id}"),
                    title: title.into(),
                    start: at + DAY,
                    ..Default::default()
                };
                let mut offer = crate::plans::sources::appointment_offer(&c, &hint, at);
                offer.idea = true;
                offer
            };
            let mut offer = appointment("first", first, now);
            keep_made(&c, &mut offer, None, now).unwrap();
            answer(&c, "vie", &offer.id, true, now + 1.).unwrap();
            let later = now + 3. * DAY;
            let mut saved = load(&c);
            let renamed = appointment("first", second, later);
            assert!(admit(&mut saved, &renamed, person_zone(&c), later).is_err());
            let repeated = appointment("second", &first.to_lowercase(), later);
            assert!(admit(&mut saved, &repeated, person_zone(&c), later).is_err());
            let mut next = appointment("second", second, later);
            keep_made(&c, &mut next, None, later).unwrap();
        }
    }

    #[test]
    fn one_place_across_agents_and_restarts_expires_at_fourteen_days() {
        let now = py::time_time();
        let (_dir, c) = fixture();
        let first = "Samedi 19 décembre, filez au marché de Noël place Carnot, ouvert jusqu’à 22h.";
        let mut offer = card("vie", first, now);
        keep_made(&c, &mut offer, None, now).unwrap();
        answer(&c, "vie", &offer.id, true, now + 1.).unwrap();
        let mut saved = load(&c);
        let another = card("bip", "Concert place Carnot", now + DAY);
        assert!(admit(&mut saved, &another, person_zone(&c), now + DAY).is_err());
        let again = Subject::new(&saved.key, "Le 20 décembre, flâne au marche de noel, place CARNOT.");
        assert!(again.recent(&saved, now + 14. * DAY - 1.));
        assert!(!again.recent(&saved, now + 14. * DAY));
        assert!(!Subject::new(&saved.key, "Visite guidée à la Fondation Bullukian").recent(&saved, now + DAY));
        let (_other_dir, other) = fixture();
        assert!(!again.recent(&load(&other), now + DAY));
        let file = std::fs::read_to_string(path(&c)).unwrap();
        assert!(!file.contains("Carnot") && !file.contains("marché"));
    }

    #[test]
    fn daily_limit_is_local_and_week_is_rolling_even_across_a_sunday() {
        let mut p = Pace::default();
        let at = ZONE.with_ymd_and_hms(2026, 12, 13, 23, 59, 0).unwrap().timestamp() as f64;
        p.days = vec![at - DAY * 2., at - DAY, at];
        assert!(!p.available(ZONE, at + 120.));
        assert!(p.available(ZONE, at + DAY * 5.));
        p.days = vec![at];
        assert!(!p.available(ZONE, at + 30.));
        assert!(p.available(ZONE, at + 120.));
    }

    #[test]
    fn yes_reply_no_silence_pause_and_restart() {
        let (_dir, c) = fixture();
        let now = py::time_time();
        let mut o = card("vie", "atelier", now);
        keep_made(&c, &mut o, None, now).unwrap();
        on_message(&c, "merci");
        on_message(&c, "Quelle heure est-il ?");
        assert_eq!(load(&c).daily.limit, START);
        on_message(&c, "Merci pour cet atelier");
        assert_eq!(load(&c).daily.limit, START);
        answer(&c, "vie", &o.id, true, now + 2.).unwrap();
        assert_eq!(load(&c).daily.limit, START + RISE);
        let mut p = Pace::default();
        for i in [0., 1., 8.] {
            let at = now + i * DAY;
            assert!(p.record(Receipt { id: "a".into(), at, until: at + DAY }, ZONE));
        }
        assert_eq!(p.limit, FLOOR);
        assert!(!p.available(ZONE, now + 15. * DAY));
        assert!(p.available(ZONE, now + 16. * DAY));
    }

    #[test]
    fn two_devices_only_one_wins_and_a_no_is_remembered() {
        let (_dir, c) = fixture();
        let now = py::time_time();
        let mut o = card("vie", "cuisine", now);
        keep_made(&c, &mut o, None, now).unwrap();
        let item = card_item(&c, &o);
        assert_eq!(item["bip_offer"]["idea"], true);
        assert!(item["bip_detail"].as_str().unwrap().contains(&help(lang_of(&c, "vie"))));
        let wins = std::thread::scope(|s| {
            let deny = || answer(&c, "vie", &o.id, false, now + 1.).is_some();
            let a = s.spawn(deny);
            let b = s.spawn(deny);
            a.join().unwrap() as usize + b.join().unwrap() as usize
        });
        assert_eq!(wins, 1);
        let stored = load(&c);
        assert_eq!((stored.daily.limit, stored.daily.declines), (START, 1));
        assert!(stored.daily.available(ZONE, now + DAY * 6.));
        let mut pace = stored.daily.clone();
        let at = now + DAY;
        assert!(pace.record(Receipt { id: "next".into(), at, until: at + DAY }, ZONE));
        let mut twice = pace.clone();
        twice.answer("next", false);
        assert_eq!(twice.limit, FLOOR);
        pace.settle(at + DAY);
        assert_eq!(pace.limit, FLOOR);
        assert!(stored.daily.available(ZONE, now + DAY * 7.));
        assert!(rule_refusal(&stored, &card("bip", "cuisine", now), now + DAY * 20.).is_some());
    }

    #[test]
    fn only_a_persons_repeated_request_for_this_agent_can_suggest_a_routine() {
        let (_dir, c) = fixture();
        let at = py::time_time();
        let mut o = card("vie", "météo", at);
        o.uses = vec![json!({"routine":{"schedule":"0 8 * * *"}})];
        let turns = vec![("main".into(), vec!["Quelle météo demain ?".into()])];
        remember_requests(&c, "vie", &turns, at - DAY);
        remember_requests(&c, "bip", &turns, at);
        assert!(!supported(&c, &o, &turns));
        remember_requests(&c, "vie", &turns, at);
        assert!(supported(&c, &o, &turns));
        assert!(!std::fs::read_to_string(path(&c)).unwrap().contains("météo"));
    }

    #[test]
    fn only_a_global_stop_withdraws_pending_ideas() {
        let (_dir, c) = fixture();
        let now = py::time_time();
        let mut o = card("vie", "football", now);
        keep_made(&c, &mut o, None, now).unwrap();
        assert!(on_message(&c, "Ne me parle jamais de foot !").is_none());
        assert_eq!(load(&c).offers.len(), 1);
        on_message(&c, "Arrête les idées du jour").unwrap();
        assert!(load(&c).offers.is_empty());
        assert!(answer(&c, "vie", &o.id, true, now + 1.).is_none());
        assert!(!load(&c).daily.available(ZONE, now + DAY * 60.));
        on_message(&c, "Reprends les idées du jour").unwrap();
        assert!(load(&c).daily.available(ZONE, now + DAY * 60.));
    }

    #[tokio::test]
    async fn without_credit_or_calendar_only_a_verified_deadline_is_delivered() {
        use crate::notebook::{self, Part, Who};
        let (dir, c) = fixture();
        let today = ZONE.timestamp_opt(py::time_time() as i64, 0).single().unwrap().date_naive();
        let due = today.succ_opt().unwrap().to_string();
        notebook::update_state(&c, |s| {
            s.insert("language".into(), json!("fr"));
        })
        .unwrap();
        let added =
            notebook::add_task(&c, Part::Main, "Rappeler le plombier", &due, "", "asked", "", &Who::agent(&c, "vie"))
                .unwrap();
        notebook::set_important(&c, &added.task.id, true).unwrap();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let tasks = notebook::open_tasks(&c, Part::Main);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].who, "vie");
        let credit = dir.path().join("fake-credit.json");
        std::fs::write(&credit, r#"{"state":"stopped"}"#).unwrap();
        assert!(!crate::calendar::reads(&c, "vie"));
        let other =
            notebook::add_task(&c, Part::Main, "Envoyer la facture", &due, "", "asked", "", &Who::agent(&c, "vie"))
                .unwrap();
        notebook::set_important(&c, &other.task.id, true).unwrap();
        for hour in [0, 8, 16, 17, 17, 18] {
            let at = ZONE.from_local_datetime(&today.and_hms_opt(hour, 5, 0).unwrap()).unwrap().timestamp() as f64;
            assert!(py::TEST_TIME
                .scope(at, crate::offer_ideas::look_with_credit(&state, Some(&credit)))
                .await
                .is_empty());
            if hour < 17 {
                assert_eq!(load(&c).daily.alerts, 0)
            }
        }
        let rows = state.store.run("SELECT text FROM outbox", vec![]).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(load(&c).daily.alerts, 1);
        assert_eq!(crate::offer_ideas::load(&c).spend.model_calls, 0);
        state.outbox.close().await;
    }

    #[tokio::test]
    async fn a_purchase_or_task_holds_ideas_and_changes_respect_stop_and_day_cap() {
        let (_dir, c) = fixture();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let agent = &c.agents["vie"];
        assert!(crate::plans::sources::may(&c, "vie"));
        let cart = crate::urgent_pay::keep(&c, "bip", &crate::card_pay::About::default(), None);
        assert!(busy(&state));
        assert!(crate::urgent_pay::answer(&c, "bip", &cart.id));
        assert!(!busy(&state));
        let job = json!({"id":"t0123456789ab","agent":"bip","state":"running"});
        crate::jobs::save(&c, job.as_object().unwrap()).unwrap();
        assert!(busy(&state));
        on_message(&c, "Arrête les idées du jour").unwrap();
        assert!(!fact(&state, agent, "idea", "One idea", "idea", Fact::Idea, |_| true).await);
        assert!(!fact(&state, agent, "train", "Train moved", "train", Fact::Change, |_| true).await);
        assert!(set_enabled(&c, true));
        assert!(fact(&state, agent, "train", "Train moved", "train", Fact::Change, |_| true).await);
        assert!(!fact(&state, agent, "train", "Train moved", "train", Fact::Change, |_| true).await);
        assert!(!fact(&state, agent, "another", "Train moved again", "train", Fact::Change, |_| true).await);
        let rows = state.store.run("SELECT text FROM outbox", vec![]).await.unwrap();
        assert_eq!(rows.len(), 1);
        let pace = load(&c).daily;
        assert_eq!((pace.deliveries, pace.alerts), (0, 1));
        state.outbox.close().await;
    }

    #[tokio::test]
    async fn a_new_calendar_date_needs_an_explicit_interest_and_the_exact_link() {
        let (_dir, c) = fixture();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let now = py::time_time().floor();
        let mut copy = json!({"agents":["vie"],"at":now-100.,"events":[]}).as_object().unwrap().clone();
        crate::calendar::write(&c, &copy).unwrap();
        let line = "Je veux visiter le musée Lumière https://museum.example/visite";
        discoveries::interest(&c, "bip", line, now - 60.);
        discoveries::interest(&c, "vie", "Musée Lumière https://museum.example/visite", now - 60.);
        assert!(load(&c).daily.interests.is_empty());
        discoveries::interest(&c, "vie", line, now - 60.);
        assert_eq!(load(&c).daily.interests.len(), 1);
        assert!(!std::fs::read_to_string(path(&c)).unwrap().contains("museum.example"));
        let start = ZONE.timestamp_opt(now as i64 + 86400, 0).unwrap().to_rfc3339();
        copy.insert("at".into(), json!(now));
        copy.insert(
            "events".into(),
            json!([{"id":"e","title":"Musée Lumière","start":start,
            "notes":"https://elsewhere.example/visite"}]),
        );
        crate::calendar::write(&c, &copy).unwrap();
        discoveries::review(&state, now).await;
        assert_eq!(load(&c).daily.deliveries, 0);
        copy.get_mut("events").unwrap()[0]["notes"] = json!("https://museum.example/visite");
        crate::calendar::write(&c, &copy).unwrap();
        discoveries::review(&state, now).await;
        discoveries::review(&state, now).await;
        let rows = state.store.run("SELECT text FROM outbox", vec![]).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0]["text"].as_str().unwrap().contains("https://museum.example/visite"));
        assert!(load(&c).daily.interests.is_empty());
        state.outbox.close().await;
    }

    #[tokio::test]
    async fn a_plan_and_a_watcher_do_not_reserve_a_whole_city() {
        let (_dir, c) = fixture();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let plan = serde_json::from_value(json!({"id":"trip","agent":"vie","kind":"trip","title":"Voyage à Lisbonne",
            "city":"Lisbonne","zone":"Europe/Paris","moments":[],"state":crate::plans::SET,"made":py::time_time()}))
        .unwrap();
        crate::plans::change(&c, |s| s.plans.push(plan));
        let agent = &c.agents["vie"];
        assert!(!fact(&state, agent, "same", "Départ", "Voyage à Lisbonne", Fact::Idea, |_| true).await);
        assert!(fact(&state, agent, "museum", "Musée au programme", "Lisbonne", Fact::Idea, |_| true).await);
        assert!(load(&c).daily.last.is_none());
        state.outbox.close().await;
    }

    #[tokio::test]
    async fn scheduler_retries_an_appointment_only_at_a_scheduled_pass() {
        use crate::plans::{sources, EventRef};
        let (dir, c) = fixture();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let start = ZONE.with_ymd_and_hms(2026, 12, 18, 14, 0, 0).unwrap();
        let copy = json!({"agents":["vie"],"events":[{"id":"a","calendar":"c","title":"Dentiste",
            "location":"Cabinet","start":start.to_rfc3339()}]});
        crate::calendar::write(&c, copy.as_object().unwrap()).unwrap();
        let at = |hour| ZONE.with_ymd_and_hms(2026, 12, 17, hour, 5, 0).unwrap().timestamp() as f64;
        let hint = sources::Hint {
            agent: "vie".into(),
            source: sources::CALENDAR.into(),
            key: "calendar:phone:a".into(),
            start: start.timestamp() as f64,
            title: "Dentiste".into(),
            place: "Cabinet".into(),
            event: Some(EventRef {
                device: String::new(),
                source: "phone".into(),
                id: "a".into(),
                calendar: "c".into(),
                start: start.timestamp() as f64,
            }),
            at: at(0) - DAY,
            ..Default::default()
        };
        let credit = dir.path().join("fake-credit.json");
        std::fs::write(&credit, r#"{"state":"stopped"}"#).unwrap();
        py::TEST_TIME
            .scope(at(0), async {
                sources::change(&c, |s| s.hints.push(hint));
            })
            .await;
        for hour in [0, 1, 7, 8, 16, 17, 17, 23] {
            py::TEST_TIME
                .scope(at(hour), async {
                    crate::offer_ideas::look_with_credit(&state, Some(&credit)).await;
                    assert_eq!(load(&c).daily.deliveries, u64::from(hour >= 17), "hour {hour}");
                })
                .await;
        }
        state.outbox.close().await;
    }

    #[tokio::test]
    async fn phone_copies_only_report_external_moves_and_stop_across_devices() {
        let (_dir, c) = fixture();
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let now = py::time_time();
        let copy = |hour: i64, external: bool| {
            let when = ZONE.timestamp_opt(now as i64 + hour * 3600, 0).unwrap().to_rfc3339();
            json!({"agents":["vie"],"at":now,"calendar_source":"phone","events":[
                {"id":"event","calendar":"c","title":"Train","external":external,"start":when}
            ]})
            .as_object()
            .unwrap()
            .clone()
        };
        let mut previous = copy(3, false);
        for (hour, external, enabled, count) in
            [(4, false, true, 0), (5, true, false, 0), (6, true, true, 1), (7, true, true, 1)]
        {
            assert!(set_enabled(&c, enabled));
            let fresh = copy(hour, external);
            crate::calendar::write(&c, &fresh).unwrap();
            crate::plans::changes::snapshot(&state, previous, fresh.clone()).await;
            previous = fresh;
            assert_eq!(state.store.run("SELECT text FROM outbox", vec![]).await.unwrap().len(), count);
        }
        state.outbox.close().await;
    }

    #[test]
    fn only_explicit_commands_bypass_confirmation() {
        assert_eq!(tool()["inputSchema"]["properties"]["action"]["enum"], json!(["offer_stop", "resume"]));
        for text in [
            "Comment arrêter les idées du jour ?",
            "N’arrête pas les idées",
            "Elle a dit « Arrête les idées »",
            "Plus d’idées pour le voyage",
            "Je ne veux plus d'idées du jour",
            "Plus d’idées du jour stp",
            "Keine Tagesideen mehr bitte",
            "No quiero más ideas del día, gracias",
        ] {
            assert!(!is_command(text));
        }
        let (_other, broken) = fixture();
        std::fs::create_dir_all(path(&broken)).unwrap();
        assert_eq!(enabled(&broken), None);
        assert!(on_message(&broken, "Arrête les idées du jour").is_none());
    }

    #[test]
    fn review_close_wordings_of_the_commands_work() {
        for line in [
            "Arrête tes idées du jour",
            "Please stop sending me daily ideas",
            "Stop aux idées du jour",
            "Arrête les idées du jour stp",
            "Arrête les idées du jour, merci",
            "Stop the daily ideas",
            "Hör auf mit den Tagesideen",
            "Deja las ideas del día",
        ] {
            assert!(is_command(line), "{line}");
        }
        assert!(is_command("Arrête les idées du jour"));
    }

    #[test]
    fn review_sentences_read_in_silence_never_slow_or_pause() {
        let (_dir, c) = fixture();
        let now = py::time_time();
        for day in [0, 1, 2, 7, 8, 9, 14, 15] {
            mentioned(&c, now + day as f64 * DAY);
        }
        let p = load(&c).daily;
        assert_eq!((p.deliveries, p.limit, p.misses, p.ignored, p.resume), (8, START, 0, 0, 0.));
        assert!(p.last.is_none());
    }

    #[test]
    fn review_a_bare_no_or_ok_about_anything_else_never_answers_the_idea() {
        let (_dir, c) = fixture();
        let now = py::time_time();
        let mut o = card("vie", "atelier", now);
        keep_made(&c, &mut o, None, now).unwrap();
        // the person answers « Non » to something else the agent asked, an hour later, in the main conversation
        on_message(&c, "Non");
        let s = load(&c);
        assert_eq!(s.offers.len(), 1);
        assert_eq!((s.daily.limit, s.daily.declines), (START, 0));
        let (_dir2, c2) = fixture();
        let mut o = card("vie", "atelier", now);
        keep_made(&c2, &mut o, None, now).unwrap();
        on_message(&c2, "ok");
        assert_eq!(load(&c2).daily.limit, START);
        assert_eq!(load(&c2).offers.len(), 1);
    }

    // Final review regressions.
    #[test]
    fn review2_ordinary_sentences_are_not_preferences() {
        let now = py::time_time();
        let (_dir, c) = fixture();
        for line in [
            "Tu peux me reparler du voyage à Lisbonne ?",
            "Tu peux me reparler de ton idée de menus ?",
            "Ne me parle plus de ça",
            "Ne me parle pas de ça",
            "Arrête de me parler de ça",
        ] {
            assert!(on_message(&c, line).is_none(), "{line}");
        }
        mentioned(&c, now);
        let before = std::fs::read(path(&c)).unwrap();
        for line in [
            "Ne me parle pas en anglais",
            "Ne me parle pas comme ça",
            "Ne me parle plus sur ce ton",
            "Arrête de me parler comme à un enfant",
            "Ne me parle pas de demain",
            "Ne me parle plus de lui",
            "Ne me parle plus de rien",
            "Ne me parle jamais de foot",
            "Ne me parle plus de ça",
            "Je ne veux plus de suggestions",
            "Non",
            "Oui",
        ] {
            assert!(on_message(&c, line).is_none(), "{line}");
            assert_eq!(std::fs::read(path(&c)).unwrap(), before);
        }
        let daily = json!(load(&c).daily);
        assert!(daily.get("blocked").is_none() && daily.get("last_topic").is_none());
        assert_eq!(enabled(&c), Some(true));
    }

    #[test]
    fn plan_receipts_and_daily_notices_share_a_minute_across_restarts() {
        let (_dir, c) = fixture();
        let now = py::time_time();
        assert!(plan_notice(&c, now));
        assert!(!plan_notice(&c, now + 59.));
        assert!(!load(&c).daily.available(ZONE, now + 59.));
        assert!(load(&c).daily.available(ZONE, now + 60.));
        assert!(plan_notice(&c, now + 60.));
    }

    #[test]
    fn review2_the_pace_slows_only_after_two_misses_in_a_row() {
        let now = py::time_time();
        let card = |p: &mut Pace, id: &str, day: f64| {
            let at = now + day * DAY;
            p.record(Receipt { id: id.into(), at, until: at + DAY }, ZONE)
        };
        let mut p = Pace::default();
        assert!(card(&mut p, "a", 0.));
        p.answer("a", false);
        assert_eq!(p.limit, START, "one « Non merci » changes nothing");
        assert!(card(&mut p, "b", 1.));
        p.answer("b", true);
        assert!(card(&mut p, "c", 2.));
        p.answer("c", false);
        assert_eq!(p.limit, START + RISE, "a yes between two noes: no slowing");
        assert!(card(&mut p, "d", 3.));
        p.settle(now + 4. * DAY + 1.);
        assert_eq!(p.limit, FLOOR, "a no then a silence: one a week");
        // a yes after that: two a week
        let mut q = p.clone();
        q.days.clear();
        assert!(card(&mut q, "e", 12.));
        q.answer("e", true);
        assert_eq!((q.limit, q.misses), (FLOOR + RISE, 0));
    }

    /// Every quarter of an hour of one day, through the scheduler's look: an appointment of tomorrow not told yet and
    /// two important tasks due tomorrow. Whatever is sent is sent at 8 h or 17 h.
    #[tokio::test]
    async fn review2_a_whole_day_of_looks_speaks_only_at_8_or_17() {
        use crate::notebook::{self, Part, Who};
        use crate::plans::{sources, EventRef};
        let (dir, c) = fixture();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let at =
            |hour: u32, minute: u32| ZONE.with_ymd_and_hms(2026, 12, 17, hour, minute, 0).unwrap().timestamp() as f64;
        notebook::update_state(&c, |s| {
            s.insert("language".into(), json!("fr"));
        })
        .unwrap();
        let due = day.succ_opt().unwrap().to_string();
        for title in ["Rappeler le plombier", "Envoyer la facture"] {
            let added =
                notebook::add_task(&c, Part::Main, title, &due, "", "asked", "", &Who::agent(&c, "vie")).unwrap();
            notebook::set_important(&c, &added.task.id, true).unwrap();
        }
        let state = AppState(std::sync::Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let start = ZONE.with_ymd_and_hms(2026, 12, 18, 14, 0, 0).unwrap();
        let copy = json!({"agents":["vie"],"events":[{"id":"a","calendar":"c","title":"Dentiste",
            "location":"Cabinet","start":start.to_rfc3339()}]});
        crate::calendar::write(&c, copy.as_object().unwrap()).unwrap();
        let hint = sources::Hint {
            agent: "vie".into(),
            source: sources::CALENDAR.into(),
            key: "calendar:phone:a".into(),
            start: start.timestamp() as f64,
            title: "Dentiste".into(),
            place: "Cabinet".into(),
            event: Some(EventRef {
                device: String::new(),
                source: "phone".into(),
                id: "a".into(),
                calendar: "c".into(),
                start: start.timestamp() as f64,
            }),
            at: at(0, 0) - DAY,
            ..Default::default()
        };
        py::TEST_TIME.scope(at(0, 0), async { sources::change(&c, |s| s.hints.push(hint)) }).await;
        let credit = dir.path().join("fake-credit.json");
        std::fs::write(&credit, r#"{"state":"stopped"}"#).unwrap();
        let mut spoken = vec![];
        let mut rows = 0;
        for hour in 0..24 {
            for minute in [5, 20, 35, 50] {
                py::TEST_TIME
                    .scope(at(hour, minute), crate::offer_ideas::look_with_credit(&state, Some(&credit)))
                    .await;
                let now_rows = state.store.run("SELECT text FROM outbox", vec![]).await.unwrap();
                for row in &now_rows[rows..] {
                    spoken.push((hour, minute, row["text"].as_str().unwrap_or_default().to_owned()));
                }
                rows = now_rows.len();
            }
        }
        eprintln!("review2 day: {spoken:#?}");
        assert_eq!(spoken.len(), 2, "{spoken:?}");
        assert_ne!((spoken[0].0, spoken[0].1), (spoken[1].0, spoken[1].1));
        assert!(spoken.iter().all(|(hour, _, _)| matches!(hour, 8 | 17)), "{spoken:?}");
        state.outbox.close().await;
    }
}
