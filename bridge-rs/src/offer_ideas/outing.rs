//! A single targeted forecast for tomorrow's outdoor event. Never follow
//! invitation URLs or send the title, notes or a home address to a provider.
use super::*;
use crate::{calendar, weather};
use chrono::{DateTime, Utc};

const HOUR: f64 = 3600.;

fn outdoor(title: &str) -> bool {
    let folded = tk::ascii_fold(&title.to_lowercase());
    folded.contains("pique-nique")
        || folded.split(|ch: char| !ch.is_alphabetic()).any(|w| {
            matches!(
                w,
                "randonnee"
                    | "rando"
                    | "velo"
                    | "picnic"
                    | "hiking"
                    | "hike"
                    | "cycling"
                    | "bike"
                    | "wanderung"
                    | "radtour"
                    | "picknick"
                    | "senderismo"
                    | "bicicleta"
            )
        })
}

fn location(row: &Value) -> Option<String> {
    let place = row["location"].as_str()?.trim();
    if weather::parse_coordinates(place).is_some() {
        return Some(place.into());
    }
    // A town and country only. Skip arbitrary free text, addresses and links.
    let (town, country) = place.split_once(',')?;
    let name =
        |s: &str| (2..=40).contains(&s.trim().len()) && s.chars().all(|c| c.is_alphabetic() || " -'’".contains(c));
    (name(town) && name(country)).then(|| place.into())
}

fn rain(body: &Value, at: f64, now: f64) -> Option<(f64, i64)> {
    let time = |v: &Value| Some(DateTime::parse_from_rfc3339(v.as_str()?).ok()?.timestamp());
    let updated = time(body.pointer("/properties/meta/updated_at")?)?;
    if !(0.0..=6. * HOUR).contains(&(now - updated as f64)) || at <= now {
        return None;
    }
    let slot = body
        .pointer("/properties/timeseries")?
        .as_array()?
        .iter()
        .find(|row| time(&row["time"]).is_some_and(|start| (0.0..HOUR).contains(&(at - start as f64))))?;
    let hour = &slot["data"]["next_1_hours"];
    let mm = hour["details"]["precipitation_amount"].as_f64()?;
    let symbol = hour["summary"]["symbol_code"].as_str()?;
    // A trace or an uncertain shower is not a reason to interrupt someone.
    (mm >= 2.
        && symbol.contains("rain")
        && hour["details"]["probability_of_precipitation"].as_f64().is_none_or(|p| p >= 60.))
    .then_some((mm, updated))
}

// MET Norway is free. Remember the day to avoid repeating the same request.
fn take_forecast(c: &Config, zone: Tz, now: f64) -> bool {
    let date = today_of(zone, now).to_string();
    let (allowed, saved) = persist(c, |s| {
        let mut spend = spend_of(s, &month_of(zone, now));
        if spend.forecast_day == date {
            return false;
        }
        spend.forecast_day = date;
        s.spend = spend;
        true
    });
    allowed && saved
}

fn line(lang: &str, title: &str, at: f64, zone: Tz, mm: f64, updated: i64) -> Option<String> {
    let date = zone.timestamp_opt(updated, 0).single()?.format("%d/%m %H:%M").to_string();
    let start = zone.timestamp_opt(at as i64, 0).single()?;
    let hour = start.format("%H:%M");
    let source = format!("MET Norway · {date} · CC BY 4.0");
    let amount = format!("{mm:.1}").trim_end_matches(".0").to_string();
    Some(match lang {
        "fr" => format!("Pour « {title} » demain à {hour}, environ {} mm de pluie sont prévus sur l’heure du départ. Prends un imperméable.\n{source}",amount.replace('.',",")),
        "de" => format!("Für „{title}“ morgen um {hour} sind in der Stunde des Starts etwa {} mm Regen vorhergesagt. Nimm eine Regenjacke mit.\n{source}",amount.replace('.',",")),
        "es" => format!("Para «{title}» mañana a las {hour} se prevén unos {} mm de lluvia en la hora de salida. Lleva un impermeable.\n{source}",amount.replace('.',",")),
        _ => format!("For “{title}” tomorrow at {hour}, about {amount} mm of rain is forecast for the hour you start. Pack a raincoat.\n{source}"),
    })
}

pub(super) async fn review(
    state: &AppState,
    agents: &[AgentConfig],
    now: f64,
    zone: Tz,
    credit: Option<&std::path::Path>,
) -> bool {
    let c = state.config();
    let Some(tomorrow) = today_of(zone, now).succ_opt() else { return false };
    let copy = calendar::read(&c);
    let recent = |data: &Dict, check: f64| {
        data.get("checked")
            .or_else(|| data.get("at"))
            .and_then(Value::as_f64)
            .is_some_and(|at| (0.0..=DAY).contains(&(check - at)))
    };
    if !recent(&copy, now) || load(&c).spend.forecast_day == today_of(zone, now).to_string() {
        return false;
    }
    let Some(rows) = copy.get("events").and_then(Value::as_array) else { return false };
    let allowed = |cfg: &Config, name: &str| {
        calendar::reads(cfg, name)
            && crate::plans::sources::may(cfg, name)
            && !crate::read_shares::has_live_share(cfg, name)
            && crate::agent_proactive::level(cfg, name) == crate::agent_proactive::Level::Smart
            && !crate::credit::now_at(credit).paused()
    };
    let Some(agent) = agents.iter().find(|a| allowed(&c, &a.name)) else { return false };
    let store = offers::load(&c);
    if !store.daily.available(zone, now) || daily::busy(state) || store.doubt != offers::Doubt::None {
        return false;
    }
    for row in rows {
        let Some(id) = row["id"].as_str().filter(|v| !v.is_empty()) else { continue };
        let Some(at) = crate::plans::event_start(row, zone) else { continue };
        let title = crate::plans::sources::clean(row["title"].as_str().unwrap_or_default(), 80);
        if today_of(zone, at) != tomorrow
            || row["all_day"] == true
            || row["cancelled"] == true
            || !outdoor(&title)
            || title.contains("://")
        {
            continue;
        }
        let Some(place) = location(row) else { continue };
        let probe = Offer {
            agent: agent.name.clone(),
            about: title.clone(),
            idea: true,
            kind: "fact".into(),
            direct: true,
            label: format!("weather {title}"),
            ..Default::default()
        };
        if offers::rule_refusal(&store, &probe, now).is_some() || offers::already_has(&c, &probe, now) {
            continue;
        }
        if crate::threads::lab::automation::admit(state, agent).await.is_err() || !take_forecast(&c, zone, now) {
            return false;
        }
        let coordinates = weather::parse_coordinates(&place);
        let (lat, lon) = match coordinates {
            Some(pair) => pair,
            None => {
                let Ok(Some(city)) = weather::geocode(&c, &place).await else { return false };
                let names = city.name.to_lowercase();
                if !place.to_lowercase().split(',').all(|part| names.split(',').any(|n| n.trim() == part.trim())) {
                    return false;
                }
                (city.lat, city.lon)
            }
        };
        let Some(clock) = DateTime::<Utc>::from_timestamp(now as i64, 0) else { return false };
        let Ok((body, false)) = weather::forecast(&c, lat, lon, clock).await else { return false };
        let Some((mm, updated)) = rain(&body, at, py::time_time()) else { return false };
        let Some(mut text) = line(lang_of(&c, &agent.name), &title, at, zone, mm, updated) else { return false };
        if coordinates.is_none() {
            text.push_str(" · © OpenStreetMap contributors");
        }
        let key = format!("forecast:{id}:{at}");
        return daily::fact(state, agent, &key, &text, &title, daily::Fact::Idea, |cfg| {
            let check = py::time_time();
            let latest = calendar::read(cfg);
            allowed(cfg, &agent.name)
                && recent(&latest, check)
                && today_of(zone, check).succ_opt() == Some(tomorrow)
                && rain(&body, at, check) == Some((mm, updated))
                && latest.get("events").and_then(Value::as_array).is_some_and(|events| events.contains(row))
        })
        .await;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[tokio::test]
    async fn only_fresh_significant_rain_for_an_authorized_outing_with_credit() {
        let zone = chrono_tz::Europe::Paris;
        let at = zone.with_ymd_and_hms(2026, 12, 17, 17, 5, 0).unwrap().timestamp() as f64;
        let start = zone.with_ymd_and_hms(2026, 12, 18, 10, 0, 0).unwrap();
        let body = json!({"properties":{"meta":{"updated_at":"2026-12-17T16:00:00Z"},
            "timeseries":[{"time":start.to_rfc3339(),"data":{"next_1_hours":{
                "details":{"precipitation_amount":3.0},"summary":{"symbol_code":"heavyrain"}}}}]}});
        assert!(rain(&body, start.timestamp() as f64, at + 7. * HOUR).is_none());
        let mut light = body.clone();
        light["properties"]["timeseries"][0]["data"]["next_1_hours"]["details"]["precipitation_amount"] = json!(0.1);
        assert!(rain(&light, start.timestamp() as f64, at).is_none());
        let dir = tempfile::tempdir().unwrap();
        let mut c = super::super::tests::config_in(dir.path());
        c.outbox.audio_max_chars = 0;
        std::fs::create_dir_all(&c.hermes.home).unwrap();
        std::fs::write(
            dir.path().join("hermes/config.yaml"),
            "model:\n  provider: lmstudio\n  base_url: http://127.0.0.1:1/v1\n  default: local\n",
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        c.weather.met_url = format!("http://{}/forecast", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let hits = count.clone();
        let router = Router::new().route(
            "/forecast",
            get(move || {
                hits.fetch_add(1, Ordering::SeqCst);
                let result = body.clone();
                async move { Json(result) }
            }),
        );
        let peer = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = AppState(Arc::new(crate::app::Services::new(c.clone()).unwrap()));
        let credit = dir.path().join("fake-credit.json");
        std::fs::write(&credit, r#"{"state":"stopped"}"#).unwrap();
        let copy = json!({"at":at,"agents":["vie"],"events":[{"id":"outing","title":"Sortie vélo",
            "start":start.to_rfc3339(),"location":"45.75,4.85"}]});
        calendar::write(&c, copy.as_object().unwrap()).unwrap();
        py::TEST_TIME
            .scope(at, async {
                let agents = smart_agents(&c);
                assert!(!review(&state, &agents, at, zone, Some(&credit)).await);
                assert_eq!(count.load(Ordering::SeqCst), 0);
                // The scheduled pass must choose the forecast over another idea.
                assert!(look(&state).await.is_empty());
                assert_eq!(load(&c).spend.model_calls, 0);
                assert!(!review(&state, &agents, at, zone, None).await);
                assert!(!take_forecast(&c, zone, at));
                assert_eq!(count.load(Ordering::SeqCst), 1);
                let rows = state.store.run("SELECT text FROM outbox", vec![]).await.unwrap();
                assert_eq!(rows.len(), 1);
                let sent = rows[0]["text"].as_str().unwrap();
                assert!(sent.contains("MET Norway") && sent.contains("3 mm") && sent.contains("17/12 17:00"), "{sent}");
                assert_eq!(load(&c).spend.eur, 0.0);
                assert_eq!(offers::load(&c).daily.deliveries, 1);
            })
            .await;
        state.outbox.close().await;
        peer.abort();
    }
}
