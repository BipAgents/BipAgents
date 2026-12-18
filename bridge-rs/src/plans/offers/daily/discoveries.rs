//! A link the person explicitly cared about now has a date in an authorized
//! calendar. Neither fetch links nor repeat arbitrary URLs from invitations.
use super::*;

const MATCHING_WORDS: usize = 2;
const MAX_LINK: usize = 240;

fn link(text: &str) -> Option<&str> {
    let mut links = text.split_whitespace().filter(|w| w.starts_with("https://"));
    let first = links.next()?;
    if links.next().is_some() || first.len() > MAX_LINK || !first.is_ascii() {
        return None;
    }
    let url = url::Url::parse(first).ok()?;
    (url.username().is_empty()
        && url.password().is_none()
        && url.domain()?.contains('.')
        && url.query().is_none()
        && url.fragment().is_none()
        && !first.contains(['<', '>', '[', ']', '(', ')', '`']))
        .then_some(first)
}

fn events(copy: &Dict) -> impl Iterator<Item = &Value> {
    copy.get("events").and_then(Value::as_array).into_iter().flatten()
}

fn eligible(c: &Config, name: &str) -> bool {
    crate::agent_proactive::level(c, name) == crate::agent_proactive::Level::Smart
        && crate::plans::sources::may(c, name)
        && !crate::notebook::health_agent(c, name)
        && !crate::read_shares::has_live_share(c, name)
        && crate::calendar::reads(c, name)
}

pub(crate) fn interest(c: &Config, name: &str, text: &str, now: f64) {
    let Some(url) = link(text) else { return };
    let subject = folded(&text.replace(url, ""));
    let Some(subject) = ["je voudrais ", "je veux ", "je m interesse ", "i want to ", "i am interested in "]
        .iter()
        .find_map(|prefix| subject.strip_prefix(prefix))
    else { return };
    if !eligible(c, name) {
        return;
    }
    let copy = crate::calendar::read(c);
    // Without a baseline there is no evidence this is news.
    if !copy.get("events").is_some_and(Value::is_array)
        || events(&copy).any(|e| link(e["notes"].as_str().unwrap_or_default()) == Some(url))
    {
        return;
    }
    let _ = try_change(c, |s| {
        if s.daily.stopped || s.doubt != Doubt::None {
            return;
        }
        let mut words = significant(&s.key, subject);
        words.sort();
        words.dedup();
        if words.len() < MATCHING_WORDS {
            return;
        }
        words.push(print(&s.key, &["interest", url]));
        let list = &mut s.daily.interests;
        list.retain(|r| now - r.at < WEEK as f64 * DAY && !(r.agent == name && r.words == words));
        list.push(Request { agent: name.into(), at: now, words });
        list.drain(..list.len().saturating_sub(HISTORY_LIMIT));
    });
}

pub(crate) async fn review(state: &AppState, now: f64) {
    let c = state.config();
    let store = load(&c);
    let zone = person_zone(&c);
    if store.daily.interests.is_empty() || !store.daily.available(zone, now) || busy(state) {
        return;
    }
    let copy = crate::calendar::read(&c);
    let Some(updated) = copy.get("at").and_then(Value::as_f64) else { return };
    if day_of(zone, updated) != day_of(zone, now) {
        return;
    }
    for r in &store.daily.interests {
        if updated <= r.at || now - r.at >= WEEK as f64 * DAY || !eligible(&c, &r.agent) {
            continue;
        }
        let Some(agent) = c.agent(Some(&r.agent)) else { continue };
        for row in events(&copy) {
            let Some(url) = row["notes"].as_str().and_then(link) else { continue };
            if r.words.last() != Some(&print(&store.key, &["interest", url])) {
                continue;
            }
            let Some(id) = row["id"].as_str().filter(|s| !s.is_empty()) else { continue };
            let Some(at) = crate::plans::event_start(row, zone) else { continue };
            if at <= now || at > now + WEEK as f64 * DAY || row["recurring"] == true {
                continue;
            }
            let title = crate::plans::sources::clean(row["title"].as_str().unwrap_or_default(), 80);
            let tokens = significant(&store.key, &title);
            if title.contains("://") || r.words.iter().filter(|w| tokens.contains(w)).count() < MATCHING_WORDS {
                continue;
            }
            let lang = lang_of(&c, &r.agent);
            let (day, time) = crate::plans::day_and_time(lang, at, zone);
            let date = crate::plans::sources::day_words(lang, updated, zone);
            let line = match lang {
                "fr" => format!("Agenda du {date} · « {title} » est annoncé pour {day} à {time} · {url}"),
                "es" => format!("Agenda del {date} · «{title}» aparece el {day} a las {time} · {url}"),
                "de" => format!("Kalender vom {date} · „{title}“ am {day} um {time} Uhr · {url}"),
                _ => format!("Calendar update on {date} · “{title}” is listed for {day} at {time} · {url}"),
            };
            let key = format!("discovery:{id}:{at}");
            if fact(state, agent, &key, &line, &title, Fact::Idea, |cfg| {
                eligible(cfg, &r.agent)
                    && load(cfg).daily.interests.contains(r)
                    && events(&crate::calendar::read(cfg)).any(|fresh| fresh == row)
            }).await {
                let _ = try_change(&c, |s| s.daily.interests.retain(|other| other.words.last() != r.words.last()));
                return;
            }
        }
    }
}
