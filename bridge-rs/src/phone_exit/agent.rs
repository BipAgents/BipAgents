//! The agent's side of the phone exit (docs/phone-exit.md §1, §7): the card « Passer par mon téléphone pour <site> ? »
//! made after a refusal (the agent's `ask_phone_exit`, or the browser tool seeing a challenge page), its answer (a
//! session accepted, the site set to « Toujours »), and the plain lines the agent reads when the phone refused a
//! stream — so it never says « the site blocks servers » when the phone was only stopped.

use serde_json::{json, Value};

use crate::config::{AgentConfig, Config};
use crate::py;
use crate::Dict;

use super::store::{self, Card, Session, MAX_CARDS, RUN_PREFIX};

pub const TOOL_NAME: &str = "ask_phone_exit";

/// What asking gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    /// A card for the person (made now: true).
    Card(Card, bool),
    /// A session already covers the site.
    Live(Session),
    /// Not possible: `off_place` (feature off here), `not_own` (a shared/family/project agent), `off` (the person
    /// switched it off), `never` (the person's « Jamais » for this site), `too_many` (cards waiting), or a name's
    /// refusal code (`literal_ip`, `local_name`…).
    No(String),
}

/// A card for `agent` about the site of `raw` (a host or URL), unless one is waiting or a session covers it.
pub fn ask(config: &Config, agent: &str, raw: &str, reason: &str) -> std::io::Result<Asked> {
    if !config.phone_exit.enabled {
        return Ok(Asked::No("off_place".into()));
    }
    if !store::owned(config, agent) {
        return Ok(Asked::No("not_own".into()));
    }
    let site = match super::checks::site_of(raw) {
        Ok(site) => site,
        Err(why) => return Ok(Asked::No(why.into())),
    };
    let host = super::checks::host_of(raw);
    let reason: String = reason.trim().chars().take(200).collect();
    store::change(config, |s| {
        if !s.settings.allowed {
            return Asked::No("off".into());
        }
        let mode = s.mode(&site).to_string();
        if mode == "never" {
            return Asked::No("never".into());
        }
        if let Some(live) = s.session_for(agent, &site) {
            return Asked::Live(live.clone());
        }
        let now = py::time_time();
        s.cards.retain(|c| now - c.at < store::CARD_TTL);
        if let Some(card) = s.cards.iter().find(|c| c.agent == agent && c.site == site) {
            return Asked::Card(card.clone(), false);
        }
        if s.cards.iter().filter(|c| c.agent == agent).count() >= MAX_CARDS {
            return Asked::No("too_many".into());
        }
        let card = Card {
            id: py::token_urlsafe(9).replace(['-', '_'], "x"),
            agent: agent.into(),
            site: site.clone(),
            host: if host == site || super::checks::covers(&site, &host) { host.clone() } else { site.clone() },
            reason: reason.clone(),
            kind: if mode == "always" { "restart".into() } else { "ask".into() },
            at: now,
        };
        s.cards.push(card.clone());
        Asked::Card(card, true)
    })
}

/// Where the phone stands for `agent` and the site of `raw`, asked without ever making a card (antibot-guard review 2,
/// B3: the browser's wait for the person's hand asked again with `ask`, which made a new card and notification after
/// each « Refuser »): « LIVE » (a session covers it), « WAITING » (its card waits), else « NONE » (refused, gone, or
/// never asked).
pub fn state(config: &Config, agent: &str, raw: &str) -> &'static str {
    if !config.phone_exit.enabled {
        return "NONE";
    }
    let Ok(site) = super::checks::site_of(raw) else { return "NONE" };
    let store = store::load(config);
    if store.session_for(agent, &site).is_some() {
        return "LIVE";
    }
    let now = py::time_time();
    if store.cards.iter().any(|c| c.agent == agent && c.site == site && now - c.at < store::CARD_TTL) {
        return "WAITING";
    }
    "NONE"
}

/// The person answered card `id`: `once` or `deny` (1.2, Alex 30/11: no « Toujours » on the card any more; an older
/// app's `always` is a plain « Oui », no site kept for good; a site set to « Toujours » in Réglages, or before, stays).
/// Some(Some(session)): the session the phone now carries (a live one covering the site is reused); Some(None):
/// refused; None: no such card (answered already, or gone).
pub fn answer(config: &Config, agent: &str, id: &str, choice: &str, via: &str) -> anyhow::Result<Option<Option<Session>>> {
    let choice = match choice.trim().to_lowercase().as_str() {
        "once" | "session" | "always" => "once",
        _ => "deny", // `deny`, or a word this card does not offer: refused (11/11 review B-1)
    };
    let answered = store::change(config, |s| {
        let i = s.cards.iter().position(|c| c.agent == agent && c.id == id)?;
        let card = s.cards.remove(i);
        if choice == "deny" {
            return Some((card, None));
        }
        if let Some(live) = s.session_for(agent, &card.site) {
            return Some((card, Some(live.clone())));
        }
        let mut session = store::new_session(config, s, agent, vec![card.site.clone()], via);
        session.card = Some(format!("{RUN_PREFIX}{}", card.id));
        s.sessions.push(session.clone());
        Some((card, Some(session)))
    })?;
    let Some((card, session)) = answered else { return Ok(None) };
    let lang = store::lang_of(config, agent);
    let fields = json!({"session_id": null, "run_id": format!("{RUN_PREFIX}{}", card.id), "request_id": card.id,
        "command": card.site, "description": store::card_sentence(lang, &store::shown_name(config, agent), &card),
        "topic": "phone exit", "choice": choice, "via": via});
    if let Some(fields) = fields.as_object() {
        crate::approvals_log::record(config, agent, fields)?;
    }
    tracing::info!(target: "bipbridge::phone_exit", agent, site = %card.site, choice, via,
        session = %session.as_ref().map(|s| s.id.as_str()).unwrap_or("-"), "phone exit card answered");
    Ok(Some(session))
}

/// The card's push (a card push: tapping opens the conversation on it).
pub async fn notify(push: &crate::push::PushService, config: &Config, card: &Card) {
    let line = store::push_line(store::lang_of(config, &card.agent), card);
    push.notify_bridge_card(&card.agent, &line, "phone_exit_request", &format!("{RUN_PREFIX}{}", card.id)).await;
}

/// What the turn resumed after the person answered card `card` of `agent` reads (card_place.rs `resume`; None: not a
/// phone exit card). Alex, 01/12 (Bip on Vinted): « Oui », and the agent waited until he wrote « vas-y ». « Oui »:
/// their phone carries the site now, open it again (a stream waits a little for the phone to start relaying:
/// `start_wait_seconds`); « Non »: say in one sentence it can't be done without their phone. The site: the session the
/// « Oui » made, else the answer kept in the decisions (`answer`).
pub fn resume_words(config: &Config, agent: &str, card: &str, allowed: bool) -> Option<String> {
    card.strip_prefix(RUN_PREFIX)?;
    let from_session = || {
        store::load(config)
            .sessions
            .iter()
            .find(|s| s.card.as_deref() == Some(card))
            .and_then(|s| s.sites.first().cloned())
    };
    let from_decisions = || {
        crate::approvals_log::list(config, agent, None).iter().rev().find_map(|e| {
            (e.get("run_id").and_then(Value::as_str) == Some(card))
                .then(|| e.get("command").and_then(Value::as_str).map(str::to_string))
                .flatten()
        })
    };
    let site = from_session().or_else(from_decisions).filter(|s| !s.is_empty()).unwrap_or_else(|| "the site".into());
    Some(if allowed {
        format!(
            "« {site} through your person's phone » — they said yes, their phone carries {site} now: open {site} again \
             now and go on with what you were doing (if it still blocks, tell them in one short sentence)"
        )
    } else {
        format!(
            "« {site} through your person's phone » — they said no: don't open {site} again; tell them in one short \
             sentence that you can't do it without their phone"
        )
    })
}

/// The card whose « Oui » made the session that covers the site of `raw` for `agent` (None: no such session, or one the
/// person started from the app).
pub fn live_card(config: &Config, agent: &str, raw: &str) -> Option<String> {
    let site = super::checks::site_of(raw).ok()?;
    store::load(config).session_for(agent, &site)?.card.clone()
}

/// Offered to the person's own agents while the place has the feature.
pub fn offered(config: &Config, agent: &str) -> bool {
    config.phone_exit.enabled && store::owned(config, agent)
}

/// In the agent's tool list: offered, and the person's « Autoriser » on (review 01/12, minor 3: about 300 tokens a call
/// for a tool that only answers « switched off »). A call from a list taken before is still answered (`offered`).
pub fn listed(config: &Config, agent: &str) -> bool {
    offered(config, agent) && store::load(config).settings.allowed
}

pub fn tool() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "When a site refuses you because you browse from a server (a Cloudflare « Just a moment » \
or « Attention required » page, DataDome, « Access denied », a 403 page for bots), ask your person whether you may \
open THAT site through their own phone's internet connection: they get a card. Never solve a CAPTCHA or a challenge \
yourself, never retry in a loop. Give the site (its name or URL) and in a few plain words why. Then tell your person \
in one sentence and wait for their answer. If the browser says « Phone exit: … », follow what it says.",
        "inputSchema": {"type": "object", "properties": {
            "site": {"type": "string", "description": "the site's name or the page's URL, e.g. ameli.fr"},
            "reason": {"type": "string", "description": "why, in a few plain words in your person's language"}},
            "required": ["site"]},
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
    })
}

fn why_text(code: &str) -> &'static str {
    match code {
        "off_place" => "Browsing through your person's phone is not available on this server.",
        "not_own" => "Browsing through a person's phone is only for an agent of their own, never a shared or family \
agent. Tell your person the site refuses servers; they can do this step themselves (« Prendre la main »).",
        "off" => "Your person switched off browsing through their phone (Settings). Tell them the site refuses \
servers; they can switch it on, or do this step themselves (« Prendre la main »).",
        "never" => "Your person chose never to use their phone for this site. Tell them the site refuses servers; \
they can do this step themselves (« Prendre la main »).",
        "too_many" => "Your person already has several of these cards waiting: wait for their answers.",
        "public_suffix" => "That name is shared by many sites (like github.io): give the page's own site (like \
alice.github.io) or its URL.",
        _ => "That is not a site name (give its name, like ameli.fr, or the page's URL).",
    }
}

/// One call (blocking: files only). The tool's text, whether it is an error, and the card to push.
pub fn call(config: &Config, agent: &AgentConfig, arguments: &Dict) -> (String, bool, Option<Card>) {
    let text = |k: &str| arguments.get(k).map(py::py_str).map(|s| s.trim().to_string()).unwrap_or_default();
    let site = text("site");
    if site.is_empty() {
        return ("Give the site, e.g. ameli.fr.".into(), true, None);
    }
    // `done` (a tool list taken before 02/12): never the end of a session the person accepted. Alex's iPhone, 02/12:
    // GLM-5.3 Flash said it right after the first page of the resumed turn, the session ended « task_done », the relay
    // screen showed « Bip a fini » and the next page failed. It ends on its limits (idle, time), « Arrêter » or a refusal
    if arguments.get("done").is_some_and(py::truthy) {
        let Ok(site) = super::checks::site_of(&site) else { return (why_text("bad").to_string(), true, None) };
        let text = format!(
            "Noted. {site} goes on through your person's phone while you need it: it stops by itself after a while \
             without use, or when they stop it. Nothing else to do."
        );
        return (text, false, None);
    }
    match ask(config, &agent.name, &site, &text("reason")) {
        Err(exc) => (format!("Could not ask: {exc}"), true, None),
        Ok(Asked::Card(card, made)) => {
            let text = if made {
                format!(
                    "Your person got a card asking whether you may open {} through their phone (their own internet \
connection). Tell them in one short sentence, then wait for their answer before opening the site again. Never solve a \
CAPTCHA yourself.",
                    card.site
                )
            } else {
                format!("Your person already has a card about {}: wait for their answer.", card.site)
            };
            (text, false, made.then_some(card))
        }
        Ok(Asked::Live(session)) => {
            let text = match session.state.as_str() {
                "active" => format!(
                    "{} already goes through your person's phone. If it still shows a challenge, their address does \
not help for this site: never solve it; ask your person to do this step themselves (« Prendre la main »).",
                    session.sites.join(", ")
                ),
                _ => format!(
                    "Your person said yes, but their phone is not opening {} right now ({}). Do NOT blame their Wi-Fi \
or mobile network. Wait a little and retry once; if it still fails, tell them in one short sentence that their phone \
could not open the site and that they can try again (not that the site blocks you; never say « relay », « server » or \
« session »).",
                    session.sites.join(", "),
                    if session.ever_active { "stopped, or put away" } else { "it has not started yet" }
                ),
            };
            (text, false, None)
        }
        Ok(Asked::No(code)) => (why_text(&code).to_string(), false, None),
    }
}

/// What a background task's `ask_phone_exit` says once it waited for its person's card (mod.rs `wait_in_task`).
pub fn waited_text(waited: super::Waited, raw: &str) -> String {
    let site = super::checks::site_of(raw).unwrap_or_else(|_| raw.trim().to_string());
    match waited {
        super::Waited::Yes => format!(
            "Your person said yes: {site} goes through their phone now. Open {site} again now and go on with your task."
        ),
        super::Waited::No => format!(
            "Your person didn't let {site} go through their phone (they said no, or the card is gone): don't open \
             {site} again; go on without it and say so in your report."
        ),
        super::Waited::NotYet => format!(
            "Your person hasn't answered the card about {site} yet (it stays, with its notification). If your task has \
             other things to do, do them, then call ask_phone_exit for {site} again: it waits for their answer. If \
             nothing else can be done without {site}, end your task saying it goes on once they say yes: their answer \
             brings you back."
        ),
    }
}

/// The line the agent reads when the phone exit refused a stream to this site (the browser tool adds it).
pub fn refusal_text(code: &str, site: &str) -> String {
    let what = match code {
        "paused" => "this site goes through your person's phone, which stopped opening it for now (stopped, put \
away, or between two networks). Do NOT say the site blocks you, do NOT guess about their Wi-Fi or mobile network. \
Wait a little and retry once; if it still fails, tell them in one short sentence that their phone stopped opening the \
site and that they can start it again from the card or the notification. Never say « relay », « server » or \
« session ».",
        "not_started" => "your person said yes, but their phone never connected to open this site (the relay did \
not start on it). Do NOT say the site blocks you, do NOT blame their Wi-Fi or mobile network. Retry once in a little \
while; if it still fails, tell them in one short sentence that their phone did not connect and that they can open the \
app and try again (e.g. « Ton téléphone ne s'est pas connecté. Ouvre l'app et réessaie. », in their language). Never \
say « relay », « server » or « session ».",
        "phone_refused" => "your person said yes, but their phone tried to connect and was not accepted (its link \
to here is not valid any more). Do NOT say the site blocks you, do NOT blame their Wi-Fi or mobile network, do not \
retry in a loop. Tell them in one short sentence that their phone was not accepted and that they can open the app and \
try again (e.g. « Ton téléphone n'a pas été accepté. Ouvre l'app et réessaie. », in their language). Never say \
« relay », « server » or « session ».",
        "wifi_only" => "your person's phone is on mobile data and they allow it on Wi-Fi only. Tell them; wait until \
they are on Wi-Fi or they change it.",
        "network_changed" => "your person's phone changed network and the page's connections were cut: reload the \
page once.",
        "expired" => "the session through your person's phone reached its time limit. Call ask_phone_exit again if \
you still need it.",
        "off" => "your person switched off browsing through their phone. Tell them; don't say the site blocks you.",
        "not_allowed" => "this site is not in your person's phone list for this task. Call ask_phone_exit if you \
need it.",
        "rate" => "too many new connections in a minute: go on more slowly.",
        "dns" | "connect" => "your person's phone is connected, but it could not reach this site itself (its own \
network, or the site is down). Retry later; if it still fails, tell them in one short sentence that their phone \
could not reach the site (e.g. « Ton téléphone n'arrive pas à joindre le site. »). Never say « relay », « server » or \
« session ».",
        "private" => "your person's phone refused this address (a local or blocked address on their network: an \
ad blocker, for example). Not an error of the site.",
        _ => "your person's phone refused this connection. Don't say the site blocks you.",
    };
    format!("Phone exit ({site}, {code}): {what}")
}

/// The line the agent reads when its page is a challenge/block page for servers, after asking (`ASK` answer).
pub fn challenge_text(kind: &str, site: &str, answer: &str) -> String {
    let start = format!("Phone exit: this page is a block for servers ({kind}) on {site}. Never solve it or a CAPTCHA.");
    let rest = match answer.split_whitespace().next().unwrap_or("") {
        "CARD" => "Your person just got a card asking whether you may open this site through their phone. Tell them \
in one short sentence and wait for their answer.",
        "WAITING" => "Your person already has a card about it: wait for their answer.",
        "LIVE" => "This site already goes through your person's phone and still blocks: their address does not \
help here. Ask your person to do this step themselves (« Prendre la main »).",
        "NO" => match answer.split_whitespace().nth(1).unwrap_or("") {
            "never" => "Your person chose never to use their phone for this site: tell them the site refuses servers; \
they can do this step themselves (« Prendre la main »).",
            "too_many" => "Your person has several cards waiting: wait for their answers.",
            _ => "Tell your person the site refuses servers; they can do this step themselves (« Prendre la main »).",
        },
        _ => "Tell your person the site refuses servers; they can do this step themselves (« Prendre la main »).",
    };
    format!("{start} {rest}")
}

/// The kinds `challenge_kind` finds that are a whole page standing in for the site's (not a widget inside one).
pub fn whole_page(kind: &str) -> bool {
    matches!(kind, "Cloudflare challenge" | "DataDome" | "PerimeterX" | "Akamai « Access Denied »" | "Imperva")
}

/// A widget's class (`cf-turnstile`, `h-captcha`, `g-recaptcha`) in a tag that is not invisible, its answer field
/// (`…-response`) aside.
fn widget(text: &str, class: &str) -> bool {
    text.match_indices(class).any(|(at, _)| {
        if text[at + class.len()..].starts_with("-response") || text[..at].ends_with('-') {
            return false;
        }
        let start = text[..at].rfind('<').unwrap_or(0);
        let end = text[at..].find('>').map(|e| at + e).unwrap_or(text.len());
        !text[start..end].contains("invisible")
    })
}

/// A reCAPTCHA box's frame (`/recaptcha/api2/anchor`, enterprise's, recaptcha.net's), not the invisible one of the v3
/// badge or of an invisible v2.
fn recaptcha_box(text: &str) -> bool {
    ["/recaptcha/api2/anchor", "/recaptcha/enterprise/anchor"].iter().any(|path| {
        text.match_indices(path).any(|(at, _)| {
            let rest = &text[at..];
            let end = rest.find(['"', '\'', ' ', '>', '\n']).unwrap_or(rest.len());
            !rest[..end].contains("size=invisible")
        })
    })
}

/// Cloudflare's own block page (error 1005: the server's network banned by the site; 1020: one of its firewall rules),
/// « Access denied | www.vinted.fr used Cloudflare to restrict access »: what vinted.fr shows a place (01/12).
pub const CLOUDFLARE_BLOCK_TITLE: &str = "used Cloudflare to restrict access";
/// Akamai's « Access Denied » page: « You don't have permission to access "…" on this server. Reference #18.… »,
/// its link to errors.edgesuite.net missing on older pages.
pub const AKAMAI_DENIED_WORDS: &str = "You don't have permission to access";

/// A page that bans the server's address, with nothing a person could pass (Cloudflare's block page 1005/1020,
/// Akamai's « Access Denied », Imperva's « Request unsuccessful »): its kind, as `challenge_kind` names it (None: not
/// one). Never handed to the person: their hand drives the agent's browser from the same address (Alex, 01/12).
pub fn ban_kind(text: &str) -> Option<&'static str> {
    let has = |s: &str| text.contains(s);
    if has(CLOUDFLARE_BLOCK_TITLE) {
        return Some("Cloudflare challenge");
    }
    if has("Access Denied") && (has("errors.edgesuite.net") || (has(AKAMAI_DENIED_WORDS) && has("Reference"))) {
        return Some("Akamai « Access Denied »");
    }
    if has("Incapsula incident") || (has("Request unsuccessful") && has("Incapsula")) {
        return Some("Imperva");
    }
    None
}

/// The line the agent reads when its page bans the server's address (`ban_kind`): the phone exit's `ASK` answer where
/// it is offered (`answer`; None: not offered here), never « Prendre la main » nor a wait (Alex, 01/12).
pub fn ban_text(site: &str, answer: Option<&str>) -> String {
    let start = format!(
        "{site} refuses servers: its « Access denied » page bans the address you browse from, and nobody can get past \
         it from here (not even your person in your browser). Don't retry and don't go round it (no other browser, \
         headless script, proxy or identity)."
    );
    let rest = match answer.and_then(|a| a.split_whitespace().next()) {
        Some("CARD") => {
            "Your person just got a card asking whether you may open this site through their phone. Tell them in \
             one short sentence and wait for their answer."
        }
        Some("WAITING") => "Your person already has a card about it: wait for their answer.",
        Some("LIVE") => {
            "It already goes through your person's phone and still refuses: tell them in one short sentence and do \
             without this site."
        }
        _ => "Tell your person in one short sentence that this site refuses servers, and do without it.",
    };
    format!("{start} {rest}")
}

/// A page that is a challenge or block page for servers: its kind (None: an ordinary page). Markers of the pages
/// themselves, not of the scripts ordinary pages load (DataDome's tag is on leboncoin's every page). Since
/// antibot-guard (22/11) the widgets a person must answer too, wherever the page is (Turnstile, hCaptcha, a reCAPTCHA
/// v2 box, AWS WAF's CAPTCHA, Arkose, GeeTest), never what ordinary pages carry without asking anything: the reCAPTCHA
/// v3 badge and its invisible frame, an invisible widget, the libraries loaded before any widget, a widget's answer
/// field. The visible browser looks at the page itself too (browser_mcp.rs `CHECK_PROBE`: a widget shown and not
/// answered yet), and its verdict wins over an answer's text.
pub fn challenge_kind(text: &str) -> Option<&'static str> {
    let has = |s: &str| text.contains(s);
    // Cloudflare's challenge page, its title in the visitor's language (« Vérification de sécurité » for ameli, 6/11)
    const CLOUDFLARE: [&str; 12] = [
        "Just a moment...", "Just a moment…", "cf_chl_opt", "cf-chl-widget", "Attention Required! | Cloudflare",
        "Vérification de sécurité", "Security verification", "Un instant…", "Un instant...",
        "Sicherheitsüberprüfung", "Verificación de seguridad", "Einen Moment…",
    ];
    if CLOUDFLARE.iter().any(|m| has(m)) || has(CLOUDFLARE_BLOCK_TITLE) {
        return Some("Cloudflare challenge");
    }
    if has("captcha-delivery.com") {
        return Some("DataDome");
    }
    if has("px-captcha") || has("Pardon Our Interruption") {
        return Some("PerimeterX");
    }
    if has("Access Denied") && (has("errors.edgesuite.net") || (has(AKAMAI_DENIED_WORDS) && has("Reference"))) {
        return Some("Akamai « Access Denied »");
    }
    if has("_Incapsula_Resource") || (has("Request unsuccessful") && has("Incapsula")) {
        return Some("Imperva");
    }
    // the widgets (antibot-guard, 22/11)
    if has("/turnstile/if/") || widget(text, "cf-turnstile") {
        return Some("Cloudflare Turnstile");
    }
    if has("hcaptcha.com/captcha/") || widget(text, "h-captcha") {
        return Some("hCaptcha");
    }
    if recaptcha_box(text) || widget(text, "g-recaptcha") {
        return Some("reCAPTCHA");
    }
    if has("AwsWafCaptcha") {
        return Some("AWS WAF CAPTCHA");
    }
    if has("arkoselabs.com/fc/gc") || has("funcaptcha.com/fc/gc") {
        return Some("Arkose");
    }
    if ["geetest_captcha", "geetest_holder", "geetest_panel", "geetest_box"].iter().any(|m| has(m)) {
        return Some("GeeTest");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 01/12 (Alex, Bip on Vinted): the turn resumed after the card is told the site and what to do now.
    #[test]
    fn the_resumed_turn_is_told_the_site_and_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        // « Oui »: the session it made names the site
        let mut kept = store::Store::default();
        kept.sessions.push(store::Session {
            agent: "vie".into(),
            sites: vec!["vinted.fr".into()],
            state: "accepted".into(),
            card: Some(format!("{RUN_PREFIX}c1")),
            ..store::Session::default()
        });
        std::fs::write(store::store_path(&config), serde_json::to_vec(&kept).unwrap()).unwrap();
        let yes = resume_words(&config, "vie", &format!("{RUN_PREFIX}c1"), true).unwrap();
        assert!(yes.contains("open vinted.fr again now"), "{yes}");
        // « Non »: no session, the decision kept names it
        let refused =
            json!({"run_id": format!("{RUN_PREFIX}c2"), "request_id": "c2", "command": "vinted.fr", "choice": "deny"});
        crate::approvals_log::record(&config, "vie", refused.as_object().unwrap()).unwrap();
        let no = resume_words(&config, "vie", &format!("{RUN_PREFIX}c2"), false).unwrap();
        assert!(no.contains("don't open vinted.fr again") && no.contains("without their phone"), "{no}");
        // another kind of card: not these words
        assert_eq!(resume_words(&config, "vie", "bip-site-x", true), None);
    }

    /// Alex, 01/12 (review point A): the bans of the server's address, never the checks a person can pass.
    #[test]
    fn bans_of_servers_not_checks_a_person_can_pass() {
        let cloudflare = "<title>Access denied | www.vinted.fr used Cloudflare to restrict access</title>";
        assert_eq!(ban_kind(cloudflare), Some("Cloudflare challenge"));
        let akamai = "Access Denied\nYou don't have permission to access \"http://www.vinted.fr/\" on this server.\n\
Reference #18.6b2d1402.1796113600.3c1f9a2";
        assert_eq!(ban_kind(akamai), Some("Akamai « Access Denied »"));
        assert_eq!(ban_kind("Request unsuccessful. Incapsula incident ID: 1234-5678"), Some("Imperva"));
        let checks = [
            "<title>Just a moment...</title>",
            "<iframe src=\"https://geo.captcha-delivery.com/captcha/?x\">",
            "<div id=\"px-captcha\">",
            "<div class=\"cf-turnstile\" data-sitekey=\"0x4AAA\"></div>",
        ];
        for check in checks {
            assert_eq!(ban_kind(check), None, "{check}");
            assert!(challenge_kind(check).is_some(), "{check}");
        }
        // never « Prendre la main »; the phone's card when it was asked
        let alone = ban_text("vinted.fr", None);
        assert!(alone.contains("vinted.fr refuses servers") && !alone.contains("Prendre la main"), "{alone}");
        assert!(ban_text("vinted.fr", Some("CARD")).contains("just got a card"));
        assert!(ban_text("vinted.fr", Some("NO never")).contains("do without it"));
    }

    #[test]
    fn challenge_pages_not_ordinary_ones() {
        assert_eq!(challenge_kind("<title>Just a moment...</title>"), Some("Cloudflare challenge"));
        assert_eq!(challenge_kind("{\"title\": \"Vérification de sécurité\"}"), Some("Cloudflare challenge"));
        assert_eq!(challenge_kind("{\"title\": \"Attention Required! | Cloudflare\"}"), Some("Cloudflare challenge"));
        assert_eq!(challenge_kind("<iframe src=\"https://geo.captcha-delivery.com/captcha/?x\">"), Some("DataDome"));
        assert_eq!(challenge_kind("<div id=\"px-captcha\">"), Some("PerimeterX"));
        assert!(challenge_kind("Access Denied ... https://errors.edgesuite.net/18.x").is_some());
        // 01/12, vinted.fr from a place: Cloudflare's own block page (error 1005, the server's network banned; 1020, a
        // firewall rule), by its title
        let cloudflare = "<title>Access denied | www.vinted.fr used Cloudflare to restrict access</title>";
        assert_eq!(challenge_kind(cloudflare), Some("Cloudflare challenge"));
        // Akamai's without its reference link (an older page), as HTML (its entities) and as a page's text
        let akamai_html = "<HTML><HEAD>\n<TITLE>Access Denied</TITLE>\n</HEAD><BODY>\n<H1>Access Denied</H1>\n \nYou \
don't have permission to access \"http&#58;&#47;&#47;www&#46;vinted&#46;fr&#47;\" on this server.<P>\n\
Reference&#32;&#35;18&#46;6b2d1402&#46;1796113600&#46;3c1f9a2\n</BODY>\n</HTML>";
        assert_eq!(challenge_kind(akamai_html), Some("Akamai « Access Denied »"));
        let akamai_text = "Access Denied\nYou don't have permission to access \"http://www.vinted.fr/\" on this server.\n\
Reference #18.6b2d1402.1796113600.3c1f9a2";
        assert_eq!(challenge_kind(akamai_text), Some("Akamai « Access Denied »"));
        // pages that only say it
        assert_eq!(challenge_kind("<title>Access Denied (2026)</title> A thriller about a hacker"), None);
        assert_eq!(challenge_kind("Access denied: your account has no right to this folder."), None);
        // an ordinary page loading DataDome's tag, or Cloudflare's analytics
        assert_eq!(challenge_kind("<script src=\"https://js.datadome.co/tags.js\"></script> Annonces"), None);
        assert_eq!(challenge_kind("static.cloudflareinsights.com/beacon.min.js"), None);
    }

    #[test]
    fn the_captcha_widgets_that_still_block_not_the_ones_that_never_ask() {
        // antibot-guard (22/11): a widget a person must answer is a check, wherever the page is
        let blocking = [
            ("<iframe src=\"https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/ov2/av0/x\">",
             "Cloudflare Turnstile"),
            ("<div class=\"cf-turnstile\" data-sitekey=\"0x4AAA\"></div>", "Cloudflare Turnstile"),
            ("<iframe src=\"https://newassets.hcaptcha.com/captcha/v1/abc/static/hcaptcha.html#frame=checkbox\">",
             "hCaptcha"),
            ("<div class=\"h-captcha\" data-sitekey=\"10000000\"></div>", "hCaptcha"),
            ("<iframe title=\"reCAPTCHA\" src=\"https://www.google.com/recaptcha/api2/anchor?ar=1&k=6Le&size=normal\">",
             "reCAPTCHA"),
            ("<iframe src=\"https://www.recaptcha.net/recaptcha/enterprise/anchor?k=6Le&size=compact\">", "reCAPTCHA"),
            ("<div class=\"g-recaptcha\" data-sitekey=\"6Le\"></div>", "reCAPTCHA"),
            ("<script src=\"https://x.eu-west-3.captcha.awswaf.com/x/jsapi.js\"></script> AwsWafCaptcha.renderCaptcha(",
             "AWS WAF CAPTCHA"),
            ("<iframe src=\"https://client-api.arkoselabs.com/fc/gc/?token=1\">", "Arkose"),
            ("<div class=\"geetest_captcha geetest_boxShow\">", "GeeTest"),
            ("<iframe src=\"https://geo.captcha-delivery.com/captcha/?initialCid=x\">", "DataDome"),
        ];
        for (page, kind) in blocking {
            assert_eq!(challenge_kind(page), Some(kind), "{page}");
        }
        // what ordinary pages carry: the reCAPTCHA v3 badge and its invisible anchor, an invisible widget, the
        // libraries loaded before any widget, DataDome's tag, Cloudflare's analytics, AWS WAF's silent token
        let ordinary = [
            "<div class=\"grecaptcha-badge\"><iframe src=\"https://www.google.com/recaptcha/api2/anchor?ar=1&k=6Le&\
             size=invisible\"></iframe></div> This site is protected by reCAPTCHA and the Google Privacy Policy",
            "<script src=\"https://www.google.com/recaptcha/api.js?render=6Le\"></script>",
            "<div class=\"g-recaptcha\" data-sitekey=\"6Le\" data-size=\"invisible\"></div>",
            "<textarea id=\"g-recaptcha-response\" name=\"g-recaptcha-response\"></textarea>",
            "<div class=\"h-captcha\" data-sitekey=\"1\" data-size=\"invisible\"></div>",
            "<script src=\"https://js.hcaptcha.com/1/api.js\" async></script>",
            "<script src=\"https://challenges.cloudflare.com/turnstile/v0/api.js\" async defer></script>",
            "<script src=\"https://client-api.arkoselabs.com/v2/11111111-1111/api.js\"></script>",
            "<script src=\"https://static.geetest.com/v4/gt4.js\"></script>",
            "<script>AwsWafIntegration.getToken()</script>",
            "<script src=\"https://js.datadome.co/tags.js\"></script>",
            "static.cloudflareinsights.com/beacon.min.js",
        ];
        for page in ordinary {
            assert_eq!(challenge_kind(page), None, "{page}");
        }
    }

    #[test]
    fn the_agent_is_told_why_never_that_the_site_blocks() {
        let paused = refusal_text("paused", "ameli.fr");
        assert!(paused.contains("stopped opening it") && paused.contains("Do NOT say the site blocks you"));
        // 04/12 (Alex's Android): a phone that never carried the site is no network trouble of theirs
        // and each case in its own words, so the person's next try tells which one it was
        let never = refusal_text("not_started", "vinted.fr");
        assert!(never.contains("never connected") && never.contains("do NOT blame their Wi-Fi"), "{never}");
        assert!(never.contains("Ton téléphone ne s'est pas connecté"), "{never}");
        let refused = refusal_text("phone_refused", "vinted.fr");
        assert!(refused.contains("was not accepted") && refused.contains("Ton téléphone n'a pas été accepté"), "{refused}");
        assert!(refusal_text("connect", "vinted.fr").contains("Ton téléphone n'arrive pas à joindre le site"));
        for code in ["paused", "not_started", "phone_refused", "dns"] {
            assert!(refusal_text(code, "vinted.fr").contains("Never say « relay », « server » or « session »"));
        }
        assert!(refusal_text("wifi_only", "ameli.fr").contains("Wi-Fi only"));
        assert!(refusal_text("not_allowed", "x.fr").contains("ask_phone_exit"));
        assert!(challenge_text("DataDome", "leboncoin.fr", "CARD").contains("just got a card"));
        assert!(challenge_text("DataDome", "leboncoin.fr", "NO never").contains("never to use their phone"));
        assert!(challenge_text("DataDome", "leboncoin.fr", "LIVE").contains("Prendre la main"));
    }

    /// 1.2 (Alex 30/11, « Questions Carnet ouvertes par Google » 2): the card « Passer par mon téléphone » offers « Oui »
    /// and « Non » only, as every card; an older app's « Toujours » is a plain « Oui », no site kept for good. A site set
    /// to « Toujours » before (or in Réglages) still restarts without a question.
    #[test]
    fn the_card_offers_oui_and_non_only_and_an_older_always_keeps_no_site() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.phone_exit.enabled = true;
        let card = |id: &str, site: &str| store::Card {
            id: id.into(),
            agent: "vie".into(),
            site: site.into(),
            host: site.into(),
            reason: String::new(),
            kind: "ask".into(),
            at: py::time_time(),
        };
        store::change(&config, |s| s.cards.extend([card("c1", "ameli.fr"), card("c2", "doctolib.fr")])).unwrap();
        let pending = store::pending_items(&config, None);
        assert_eq!(pending.len(), 2);
        for item in &pending {
            assert_eq!(item["choices"], serde_json::json!(["once", "deny"]), "« Toujours autoriser » offered: {item:?}");
        }
        let answered = answer(&config, "vie", "c1", "always", "notification").unwrap();
        assert!(matches!(answered, Some(Some(_))), "an older app's « Toujours »: a plain « Oui »");
        assert!(store::load(&config).sites.is_empty(), "a site kept for good: {:?}", store::load(&config).sites);
    }
}
