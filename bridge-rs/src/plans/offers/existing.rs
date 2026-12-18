//! Compare the work behind a proposal with the person's current setup. No
//! prompts, other agents' names or match details leave these checks.
use super::{folded, param, param_at, stem, Offer, NOT_ABOUT, WHAT_WORDS};
use crate::config::Config;
use crate::routines::{self, Routine, Schedule};
use crate::{connectors, triggers};
use chrono::{TimeZone, Timelike};
use std::collections::BTreeSet;

const REFUSAL: &str = "Not done: this work is already set up. Don't offer it again.";

/// Use the same vocabulary as offer history, but compare the instructions
/// themselves. Names like « Point du matin » are neither necessary nor sufficient.
fn terms(text: &str) -> BTreeSet<String> {
    const SETUP: &[&str] = &[
        "routine",
        "chaque",
        "tous",
        "every",
        "daily",
        "quotidien",
        "quotidienne",
        "matinal",
        "matinale",
        "journee",
        "weekly",
        "creer",
        "create",
        "programme",
        "programmer",
        "schedule",
        "surveille",
        "surveiller",
        "previen",
        "watch",
        "notify",
        "monitor",
        "when",
        "veilleur",
        "watcher",
        "fois",
        "rappelle",
        "remind",
    ];
    let mut words = BTreeSet::new();
    let text = folded(&crate::tools_knowledge::spaced_punctuation(text))
        .replace("le temps qu il fera", "brief meteo")
        .replace("programme du jour", "agenda")
        .replace("ce qui m attend aujourd hui", "brief");
    for word in text.split_whitespace().map(stem) {
        if word.len() < 3 || SETUP.contains(&word) || NOT_ABOUT.iter().any(|w| stem(w) == word) {
            continue;
        }
        let term = match word {
            "rdv" | "rendez" | "appointment" | "termin" | "cita" | "planning" => "calendar",
            "briefing" | "brief" | "point" | "recap" | "recapitulatif" | "resume" | "summary" | "bilan" => "brief",
            _ => WHAT_WORDS.iter().find(|(_, words)| words.contains(&word)).map_or(word, |(name, _)| name),
        };
        words.insert(term.to_string());
    }
    words
}

fn brief(words: &BTreeSet<String>) -> bool {
    // The plural stemmer turns French "temps" into "temp".
    (words.contains("weather") || words.contains(stem("temps"))) && words.contains("calendar")
        || words.contains("brief") && words.iter().all(|w| matches!(w.as_str(), "brief" | "weather" | "calendar"))
}

fn same(a: &str, b: &str) -> bool {
    if !a.trim().is_empty() && folded(a) == folded(b) {
        return true;
    }
    let (a, b) = (terms(a), terms(b));
    if brief(&a) || brief(&b) {
        return brief(&a) && brief(&b);
    }
    let common = a.intersection(&b).count();
    let shorter = a.len().min(b.len());
    // A generic action alone ("track", "brief", "price") does not identify a subject.
    common >= 2 && common * 2 >= shorter
        || common == 1
            && shorter == 1
            && a.intersection(&b).any(|w| w != "brief" && !WHAT_WORDS.iter().any(|(name, _)| w.as_str() == *name))
        || !a.is_empty() && a == b
}

fn overlaps(config: &Config, r: &Routine, schedule: &Schedule, now: f64, until: Option<f64>) -> bool {
    use Schedule::*;
    let end = r.frame.until.into_iter().chain(until).fold(now + 366. * 86400., f64::min);
    let zone = routines::zone(config);
    let date = |at: f64| zone.timestamp_opt(at as i64, 0).single().map(|d| d.date_naive()).unwrap_or_default();
    // Callers have already established the same kind of work.
    let briefs = brief(&terms(&r.prompt));
    match (&r.schedule, schedule) {
        (Once { at: a }, Once { at: b }) => (*a - *b).abs() <= 600.,
        (Once { .. }, _) | (_, Once { .. }) => false,
        (Cron { expr: a }, Cron { expr: b }) => routines::cron_overlap(a, b, date(now), date(end), briefs),
        (Interval { minutes: a }, Interval { minutes: b }) => a.max(b) <= &a.min(b).saturating_mul(2),
        // For a fixed daily interval, compare its actual phase. A check every
        // 24 hours in the evening does not cover the following morning.
        (Interval { minutes }, Cron { expr }) | (Cron { expr }, Interval { minutes }) => {
            if *minutes == 0 || !matches!(routines::parse(expr, zone), Ok(Cron { .. })) {
                return false;
            }
            if *minutes <= 120 {
                return true;
            }
            if *minutes > 1440 || 1440 % minutes != 0 {
                return false;
            }
            let start = if matches!(r.schedule, Interval { .. }) { r.next_run.unwrap_or(r.created) } else { now };
            let Some(t) = zone.timestamp_opt(start as i64, 0).single() else { return false };
            let offset = (t.hour() * 60 + t.minute()) % minutes;
            (offset..1440)
                .step_by(*minutes as usize)
                .any(|m| routines::cron_overlap(&format!("{} {} * * *", m % 60, m / 60), expr, date(now), date(end), briefs && *minutes == 1440))
        }
    }
}

fn routines_of(config: &Config, now: f64) -> std::io::Result<Vec<Routine>> {
    let mut rows = routines::try_load(config)?.unwrap_or_default().routines;
    let shared = crate::vault::others_facing_agents(config);
    rows.retain(|r| {
        r.by.is_none()
            && !shared.contains(&r.agent)
            && r.repeat != Some(0)
            && r.frame.until.is_none_or(|t| t > now)
            && !matches!(r.schedule, Schedule::Once { at } if at <= now)
    });
    Ok(rows)
}

/// Keep the entire object and condition in order, including short model names,
/// directions, negations and thresholds. Only remove wording used to request the watch.
/// A price drop or availability alone cannot identify the object.
fn same_monitor(installed: &str, requested: &str) -> bool {
    fn words(text: &str) -> Vec<String> {
        let text = text.replace(['<', '≤'], " less ").replace(['>', '≥'], " greater ");
        let text = folded(&crate::tools_knowledge::spaced_punctuation(&text));
        let tickets = text.split_whitespace().any(|w| matches!(w, "billets" | "billet"));
        text.split_whitespace()
            .filter_map(|word| match word {
                "le" | "la" | "les" | "des" | "du" | "de" | "un" | "une" | "a" | "au" | "aux" | "mon" | "mes"
                | "je" | "te" | "moi" | "quand" | "si" | "sont" | "en" | "surveille" | "surveiller" | "previens"
                | "watch" | "monitor" | "notify" | "me" | "the" | "when" => None,
                // Watching concert tickets without another condition means their sale.
                "vente" if tickets => None,
                "trie" | "classe" => Some("classer".into()),
                other => Some(other.into()),
            })
            .collect()
    }
    let installed = words(installed);
    if installed != words(requested) {
        return false;
    }
    let identifiers: BTreeSet<_> = installed.iter().map(String::as_str).filter(|word| {
        !matches!(*word,
            "nouveau" | "nouveaux" | "nouvelle" | "nouvelles" | "baisse" | "hausse" | "dispo" | "disponible"
            | "prix" | "price" | "drop" | "drops" | "new" | "available" | "classer" | "less" | "greater"
            | "d" | "ce" | "cet" | "cette" | "produit" | "article" | "sur" | "this" | "item" | "product"
        )
    }).collect();
    identifiers.len() >= 2
}

fn watching(config: &Config, now: f64, prompt: &str, every: Option<&str>) -> bool {
    let shared = crate::vault::others_facing_agents(config);
    connectors::all(config).into_iter().any(|(agent, c)| {
        !shared.contains(&agent) && c.watch.is_some_and(|w| {
            w.until.is_none_or(|t| t > now)
                && every.is_none_or(|interval| {
                    // A more frequent check already covers the proposed cadence.
                    matches!((crate::watchers::parse_every(&w.every), crate::watchers::parse_every(interval)),
                        (Ok(current), Ok(wanted)) if current <= wanted)
                })
                && same_monitor(&c.description, prompt)
                && w.purchase.is_none_or(|p| folded(prompt).contains(&folded(&p.what)))
        })
    })
}

fn triggered(config: &Config, now: f64, matches: impl Fn(&triggers::Trigger) -> bool) -> bool {
    let shared = crate::vault::others_facing_agents(config);
    triggers::snapshot(config).is_ok_and(|s| {
        s.triggers.iter().any(|t| t.enabled && !shared.contains(&t.agent) && t.ends.is_none_or(|end| end > now) && matches(t))
    })
}

/// Does any action on this offer already exist? Read the relevant local registries
/// afresh for personal agents only, without a model, secrets or writes. Compare
/// routine/reminder instructions and clocks (daily and weekday briefs share a morning), watcher
/// descriptions, conditions and cadence, enabled trigger instructions and mail
/// filters, reply watches by account, connector registrations by description, and
/// active tasks by exact prompt on the same agent. Labels and topics are not evidence.
/// An unreadable registry or invalid schedule gives no match for that action. A
/// separate confirmed match still counts. Daily ideas additionally compare
/// exact plan subjects, pending actions and agent names. A word shared
/// with a plan title is not evidence that the work is covered.
pub fn already_has(config: &Config, offer: &Offer, now: f64) -> bool {
    if offer.idea {
        let exact = |text: &str| !offer.about.is_empty() && folded(text) == folded(&offer.about);
        if crate::plans::read_store(config).is_ok_and(|plans| plans.plans.iter().any(|plan| {
            exact(&plan.title)
                || plan.event.as_ref().is_some_and(|e| offer.subject == format!("calendar:{}:{}", e.source, e.id))
        })) {
            return true;
        }
        let pending = super::load(config);
        if pending.doubt != super::Doubt::None
            || pending
                .offers
                .iter()
                .any(|other| other.id != offer.id && other.expires > now && (
                    (!offer.subject.is_empty() && other.subject == offer.subject)
                    || (exact(&other.about) && other.kind == offer.kind && other.uses == offer.uses
                        && other.params == offer.params && folded(&offer.prompt) == folded(&other.prompt))
                ))
        {
            return true;
        }
        if offer.uses.iter().any(|u| u["tool"] == crate::guide::PROPOSE_AGENT) {
            let related = exact;
            if !crate::guide::is_guide(config, &offer.agent)
                || config.agents.values().any(|a| {
                    related(&a.display_name) || related(&a.name) || related(a.category.as_deref().unwrap_or(""))
                })
                || crate::guide::load(config).proposals.iter().any(|p| serde_json::json!(p).as_object().is_some_and(|v| v.values().filter_map(|s| s.as_str()).any(related)))
            {
                return true;
            }
        }
    }
    let routine = |schedule: &Schedule, words: &str, until| {
        routines_of(config, now).is_ok_and(|rows| {
            rows.iter().any(|r| same(&r.prompt, words) && overlaps(config, r, schedule, now, until))
        })
    };
    if offer.kind == "reminder" && routine(&Schedule::Once { at: param_at(offer) }, param(offer, "say"), None) {
        return true;
    }
    if offer.kind == crate::plans::sources::REPLY_WATCH
        && triggered(config, now, |t| {
            t.by == triggers::REPLIES && t.mail.as_ref().is_some_and(|m| m.account == param(offer, "account"))
        })
    {
        return true;
    }
    for u in &offer.uses {
        let tool = u.get("tool").and_then(|v| v.as_str()).unwrap_or_default();
        let duplicate = if let Some(r) = u.get("routine") {
            let zone = crate::dates::load(config).zone();
            let Ok(schedule) = routines::parse(r["schedule"].as_str().unwrap_or_default(), zone) else { continue };
            let words = r["prompt"].as_str().filter(|s| !s.is_empty()).unwrap_or(&offer.prompt);
            routine(&schedule, words, offer.routine.as_ref().and_then(|a| a.until))
        } else if let Some(w) = u.get("watcher") {
            w["every"].as_str().is_some_and(|every| watching(config, now, &offer.prompt, Some(every)))
        } else if tool == connectors::REGISTER {
            connectors::all(config).into_iter().any(|(agent, c)| {
                c.watch.is_none() && same_monitor(&c.description, &offer.prompt)
                    && crate::agent_proactive::has_setting(config, &agent)
            })
        } else if tool == triggers::TOOL_NAME {
            triggered(config, now, |t| {
                same_monitor(&t.prompt, &offer.prompt) && t.mail.as_ref().is_none_or(|m| {
                    let prompt = offer.prompt.to_lowercase();
                    let filters = [&m.from, &m.words];
                    filters.iter().flat_map(|f| f.split(',')).all(|v| prompt.contains(&v.trim().to_lowercase()))
                        && (m.account.is_empty() || offer.uses.iter().any(|u| u["mailbox"].as_str() == Some(&m.account)))
                })
            })
        } else if u.get("task").is_some() || tool == crate::jobs::START_TASK {
            crate::jobs::same_task(config, &offer.agent, &offer.prompt).is_some()
        } else {
            false
        };
        if duplicate {
            return true;
        }
    }
    false
}

pub(super) fn check(config: &Config, offer: &Offer, now: f64) -> Result<(), String> {
    if already_has(config, offer, now) {
        Err(REFUSAL.into())
    } else {
        Ok(())
    }
}

/// Use the time the person gave for a generic routine hint, if any.
fn requested_clock(text: &str) -> Option<Schedule> {
    static CLOCK: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\b([01]?\d|2[0-3]) *[:h] *([0-5]\d)?\b").unwrap());
    let expr = if let Some(c) = CLOCK.captures(text) {
        format!("{} {} * * *", c.get(2).map_or("0", |m| m.as_str()), &c[1])
    } else {
        folded(text)
            .split_whitespace()
            .find_map(|w| match w {
                "morning" | "matin" => Some("0 6-10 * * *"),
                "evening" | "soir" => Some("0 18-22 * * *"),
                _ => None,
            })?
            .to_string()
    };
    Some(Schedule::Cron { expr })
}

/// A tip about "this" request must be compared before its text is discarded.
/// Another watcher or routine on this place is no reason to skip it.
pub(crate) fn known_request(config: &Config, id: &str, text: &str, now: f64) -> bool {
    match id {
        "routine" => routines_of(config, now).is_ok_and(|rows| {
            let clock = requested_clock(text);
            rows.iter().any(|r| {
                !matches!(r.schedule, Schedule::Once { .. })
                    && same(&r.prompt, text)
                    && clock.as_ref().is_none_or(|c| overlaps(config, r, c, now, None))
            })
        }),
        "watchers" => watching(config, now, text, None)
            || triggered(config, now, |t| t.mail.is_none() && same_monitor(&t.prompt, text)),
        _ => false,
    }
}

/// Fixed suggestions can also become obsolete while queued or displayed.
pub(crate) fn known_tip(config: &Config, id: &str, service: Option<&str>, now: f64) -> bool {
    match id {
        "morning_brief" | "podcast" => routines_of(config, now).is_ok_and(|rows| {
            rows.iter().any(|r| {
                let words = terms(&r.prompt);
                let expr = match id {
                    "morning_brief" if brief(&words) => "0 6-10 * * *",
                    "podcast" if words.contains("podcast") => "0 * * * 5",
                    _ => return false,
                };
                overlaps(config, r, &Schedule::Cron { expr: expr.into() }, now, None)
            })
        }),
        "connectors" => service.is_some_and(|s| {
            connectors::all(config).into_iter().any(|(agent, c)| {
                (c.slug == s || folded(&c.name) == s.replace('_', " "))
                    && crate::agent_proactive::has_setting(config, &agent)
            })
        }),
        "family" => crate::family_agent::own(config).is_some(),
        _ => false,
    }
}

/// Plans also schedule work without passing through offer_act. Keep the
/// remaining moments and senders when only part of a plan already exists.
pub(crate) fn remaining(config: &Config, plan: &mut crate::plans::Plan, now: f64) -> bool {
    let rows = routines_of(config, now).unwrap_or_default();
    let covered = |words: &str, schedule: Schedule| {
        rows.iter().any(|r| same(&r.prompt, words) && overlaps(config, r, &schedule, now, None))
    };
    if let Some(repeat) = &mut plan.repeat {
        let mut clocks = crate::plans::habit_schedules(repeat, 0).into_iter();
        repeat
            .times
            .retain(|_| clocks.next().is_none_or(|(expr, _)| !covered(&plan.moments[0].say, Schedule::Cron { expr })));
        if repeat.times.is_empty() {
            return false;
        }
        plan.moments[0].at = crate::plans::first_habit_run(repeat, routines::zone(config), now);
    } else {
        plan.moments.retain(|m| m.route || m.offer.is_some() || !covered(&m.say, Schedule::Once { at: m.at }));
    }
    if !plan.watch.is_empty() {
        let account = crate::plans::mailbox_of(config, &plan.agent);
        plan.watch.retain(|sender| {
            !triggered(config, now, |t| {
                t.mail.as_ref().is_some_and(|m| {
                    Some(&m.account) == account.as_ref()
                        && m.from.split(',').any(|d| d.trim().eq_ignore_ascii_case(&sender.domain))
                        && same(&t.prompt, &plan.title)
                })
            })
        });
    }
    !plan.moments.is_empty()
}
