//! A movement confirmed by the phone's next copy is news even without
//! an accepted plan. SET plans already have their own delivery path.
use super::*;

pub(super) fn changed(old: &Dict, copy: &Dict, zone: Tz, now: f64) -> Vec<(EventRef, String, EventNews)> {
    let mut found = Vec::new();
    if old.get("calendar_source") != copy.get("calendar_source") {
        return found;
    }
    let Some(rows) = old.get("events").and_then(Value::as_array) else { return found };
    let mut ids = std::collections::HashSet::new();
    let mut repeated = std::collections::HashSet::new();
    for row in rows {
        if let Some(id) = row["id"].as_str() {
            if !ids.insert(id) {
                repeated.insert(id);
            }
        }
    }
    for row in rows {
        let field = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let id = field("id");
        let title = sources::clean(&field("title"), 100);
        if id.is_empty() || title.is_empty() || row.get("all_day").is_some_and(py::truthy) {
            continue;
        }
        if repeated.contains(id.as_str()) || row.get("recurring").is_some_and(py::truthy) {
            continue;
        }
        let Some(start) = event_start(row, zone) else { continue };
        let calendar = field("calendar");
        if start <= now || start > now + sources::LOOK_DAYS as f64 * 86400. {
            continue;
        }
        let event = EventRef { source: "phone".into(), device: copy_source(copy).to_owned(), id, calendar, start };
        // Disappearance alone says nothing about who made a change.
        let current = same_id(copy, &event.id);
        let [fresh] = current.as_slice() else { continue };
        if fresh["external"] != true
            || fresh["calendar"] != row["calendar"]
            || fresh["title"] != row["title"]
            || fresh["all_day"] == true
            || fresh["recurring"] == true
            || row["cancelled"] == true
        {
            continue;
        }
        let news = event_news(&event, copy, zone);
        match news {
            EventNews::Same => continue,
            EventNews::Cancelled
                if event.calendar.is_empty() || copy.get("calendars").and_then(Value::as_array).is_none() =>
            {
                continue
            }
            EventNews::Moved { start, .. } if start <= now => continue,
            _ => {}
        }
        found.push((event, title, news));
    }
    found
}

// Withdraw outdated proposals even when the owner made the change, no
// message is due, or more than one event in a copy changed.
pub(super) fn invalidate(c: &Config, stale: &std::collections::HashSet<String>) {
    if stale.is_empty() || !offers::load(c).offers.iter().any(|o| stale.contains(&o.subject)) {
        return;
    }
    offers::change(c, |s| {
        s.offers.retain(|o| {
            if !stale.contains(&o.subject) {
                return true;
            }
            s.daily.withdraw(&o.id);
            false
        })
    });
}

pub(crate) async fn snapshot(state: &AppState, previous: Dict, copy: Dict) {
    let c = state.config();
    let Some(name) = sources::most_written(
        &c,
        crate::calendar::agents(&c)
            .into_iter()
            .filter(|a| {
                sources::may(&c, a) && crate::calendar::reads(&c, a) && !crate::read_shares::has_live_share(&c, a)
            })
            .collect(),
    ) else {
        return;
    };
    let Some(agent) = c.agent(Some(&name)) else { return };
    let zone = person_zone(&c);
    if previous.get("calendar_source") != copy.get("calendar_source") {
        return;
    }
    let stale = offers::load(&c)
        .offers
        .into_iter()
        .filter_map(|o| {
            let id = o.subject.strip_prefix("calendar:phone:")?;
            let rows = same_id(&copy, id);
            let at = o.params.as_ref()?.pointer("/event/start")?.as_f64()?;
            (rows.len() != 1 || rows[0]["cancelled"] == true || event_start(rows[0], zone) != Some(at))
                .then_some(o.subject)
        })
        .collect();
    invalidate(&c, &stale);
    for (event, title, news) in changed(&previous, &copy, zone, py::time_time()) {
        if load(&c).plans.iter().any(|p| p.state == SET && p.event.as_ref().is_some_and(|e| e.id == event.id)) {
            continue;
        }
        let current = |cfg: &Config| {
            let latest = crate::calendar::read(cfg);
            crate::calendar::reads(cfg, &name)
                && latest.get("calendar_source") == copy.get("calendar_source")
                && same_id(&latest, &event.id) == same_id(&copy, &event.id)
                && event_news(&event, &latest, zone) == news
        };
        if !current(&c) {
            continue;
        }
        if alert(state, agent, &event, &title, &news, current).await {
            break;
        }
    }
}

fn update_line(lang: &str, title: &str, start: Option<f64>, zone: Tz) -> String {
    if let Some(at) = start {
        let (day, time) = day_and_time(lang, at, zone);
        match lang {
            "fr" => format!("« {title} » est maintenant prévu {day} à {time}."),
            "es" => format!("«{title}» pasa al {day} a las {time}."),
            "de" => format!("„{title}“ ist jetzt am {day} um {time} Uhr."),
            _ => format!("“{title}” is now scheduled for {day} at {time}."),
        }
    } else {
        match lang {
            "fr" => format!("« {title} » a été annulé."),
            "es" => format!("Se ha cancelado «{title}»."),
            "de" => format!("„{title}“ wurde abgesagt."),
            _ => format!("“{title}” was cancelled."),
        }
    }
}

pub(super) async fn alert(
    state: &AppState,
    agent: &AgentConfig,
    event: &EventRef,
    title: &str,
    news: &EventNews,
    current: impl Fn(&Config) -> bool,
) -> bool {
    let c = state.config();
    let lang = lang_of(&c, &agent.name);
    let zone = person_zone(&c);
    let (line, to) = match news {
        EventNews::Same => return false,
        EventNews::Cancelled => (update_line(lang, title, None, zone), 0.),
        EventNews::Moved { start, .. } => (update_line(lang, title, Some(*start), zone), *start),
    };
    let subject = format!("calendar:{}:{}", event.source, event.id);
    let identity = format!("{}:{}:{}", subject, event.start, to);
    offers::daily::fact(state, agent, &identity, &line, title, offers::daily::Fact::Change, current).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unplanned_changes_never_claim_to_have_adjusted_reminders() {
        let zone = chrono_tz::Europe::Paris;
        let at = zone.with_ymd_and_hms(2026, 12, 17, 8, 12, 0).unwrap().timestamp() as f64;
        assert_eq!(
            update_line("fr", "Train", Some(at), zone).split_whitespace().collect::<Vec<_>>().join(" "),
            "« Train » est maintenant prévu jeudi 17 à 8 h 12."
        );
        assert_eq!(update_line("fr", "Atelier", None, zone), "« Atelier » a été annulé.");
    }

    #[test]
    fn moved_train_and_cancelled_meeting_but_no_false_alert_from_missing_calendar() {
        let zone = chrono_tz::Europe::Paris;
        let now = zone.with_ymd_and_hms(2026, 12, 7, 9, 0, 0).unwrap().timestamp() as f64;
        let mut copy = json!({"calendars":[{"id":"c"}],"from":"2026-12-01","to":"2026-12-15",
            "events":[{"id":"a","calendar":"c","title":"Train","start":"2026-12-08T08:32:00+01:00"},
                {"id":"b","calendar":"c","title":"Atelier","start":"2026-12-09T14:00:00+01:00"}]});
        let old = copy.as_object().unwrap().clone();
        assert!(changed(&old, &Dict::new(), zone, now).is_empty());
        assert!(changed(&old, &old, zone, now).is_empty());
        copy["events"][0]["start"] = json!("2026-12-08T08:12:00+01:00");
        copy["events"][0]["external"] = json!(true);
        copy["events"][1]["external"] = json!(true);
        copy["events"][1]["cancelled"] = json!(true);
        let updates = changed(&old, copy.as_object().unwrap(), zone, now);
        assert_eq!(updates.len(), 2);
        assert!(matches!(updates[0].2,EventNews::Moved{delta,..} if delta== -1200.));
        assert_eq!(updates[1].2, EventNews::Cancelled);
        copy["calendars"] = json!([]);
        copy["events"] = json!([]);
        assert!(changed(&old, copy.as_object().unwrap(), zone, now).is_empty());
    }

    #[test]
    fn review_a_new_identifier_and_five_own_edits_are_silent() {
        let zone = chrono_tz::Europe::Paris;
        let now = zone.with_ymd_and_hms(2026, 12, 7, 9, 0, 0).unwrap().timestamp() as f64;
        let old = json!({"calendars":[{"id":"c"}],"from":"2026-12-01","to":"2026-12-15",
            "events":[{"id":"c:1","calendar":"c","title":"Dentiste","start":"2026-12-08T14:00:00+01:00"}]});
        let mut copy = old.clone();
        copy["events"][0]["id"] = json!("c:2"); // the same event, the phone gave it another identifier
        let updates = changed(old.as_object().unwrap(), copy.as_object().unwrap(), zone, now);
        assert!(updates.is_empty());
        let event = EventRef {
            device: String::new(),
            source: "phone".into(),
            calendar: "c".into(),
            id: "c:1".into(),
            start: event_start(&old["events"][0], zone).unwrap(),
        };
        assert_eq!(event_news(&event, copy.as_object().unwrap(), zone), EventNews::Same);
        let events: Vec<Value> = (0..5)
            .map(|i| json!({"id":format!("e{i}"),"calendar":"c","title":format!("RDV {i}"),"start":format!("2026-12-0{}T10:00:00+01:00", 8 + i % 2)}))
            .collect();
        let old = json!({"calendars":[{"id":"c"}],"from":"2026-12-01","to":"2026-12-15","events":events});
        let mut copy = old.clone();
        for e in copy["events"].as_array_mut().unwrap() {
            e["start"] = json!(e["start"].as_str().unwrap().replace("T10:", "T11:"));
        }
        assert_eq!(changed(old.as_object().unwrap(), copy.as_object().unwrap(), zone, now).len(), 0);
        copy["events"][0]["external"] = json!(true);
        assert_eq!(changed(old.as_object().unwrap(), copy.as_object().unwrap(), zone, now).len(), 1);
        copy["calendar_source"] = json!("tablet");
        assert!(changed(old.as_object().unwrap(), copy.as_object().unwrap(), zone, now).is_empty());
    }
}
