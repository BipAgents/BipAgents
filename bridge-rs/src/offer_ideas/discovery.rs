//! Project private facts to public search choices locally. Never interpolate a
//! notebook sentence, a person's name, an address or an itinerary into a query.
use super::*;
use crate::notebook::{self, Part};
use chrono::{Days, NaiveDate, Weekday};
use std::io::Read;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub proof: Option<practical::Proof>,
    pub query: String,
    pub kind: &'static str,
    pub window: Option<(NaiveDate, NaiveDate)>,
}

pub(super) fn fold(text: &str) -> String {
    tk::ascii_fold(&text.trim().to_lowercase().replace('’', "'").replace('œ', "oe").replace('€', "eur"))
}

// INSEE, Code officiel géographique via geo.api.gouv.fr, Licence Ouverte 2.0.
// Snapshot 2026-12-18. Regenerate from https://geo.api.gouv.fr/communes?fields=nom
// with jq -r 'map(.nom)|unique|join("\n")' | gzip -n > communes.txt.gz
pub(super) fn city(text: &str) -> Option<String> {
    static TOWNS: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
        let mut data = String::new();
        flate2::read::GzDecoder::new(&include_bytes!("communes.txt.gz")[..])
            .read_to_string(&mut data)
            .expect("bundled commune names");
        data.lines().map(|name| (fold(name), name.to_string())).collect()
    });
    let name = fold(text);
    if name == "da nang" || name == "danang" || text.trim().to_lowercase() == "đà nẵng" {
        return Some("Da Nang".into());
    }
    TOWNS
        .get(&name)
        .cloned()
        .or_else(|| notebook::trip_auto::known_city(text, "fr").filter(|place| fold(place) == name))
}

// An older calendar/conversation pass may suggest a free-form question.
// Only public topics from the original item may cross the search boundary.
// A model-proposed URL, even on a known host, can carry private details.
pub(super) fn public_targets(line: &str) -> (Vec<String>, Vec<&'static str>) {
    let text = fold(line);
    let mut queries = vec![];
    let mut pages = vec![];
    for (topic, page) in [
        ("Louvre", "https://www.louvre.fr/visiter/horaires-tarifs"),
        ("musée d'Orsay", "https://www.musee-orsay.fr/fr/visite"),
        ("tour Eiffel", "https://www.toureiffel.paris/fr/tarifs-horaires"),
        ("Musée Lumière", "https://www.institut-lumiere.org/"),
    ] {
        if text.contains(&fold(topic)) {
            pages.push(page);
        }
    }
    let place = match line.rsplit_once('·') {
        Some((_, location)) => city(location.trim()),
        None => notebook::trip_auto::known_city(line, "fr"),
    };
    if let Some(place) = place {
        for topic in [
            "musée",
            "marché de Noël",
            "marché",
            "piscine",
            "patinoire",
            "salon du livre",
            "jardin botanique",
            "zoo",
            "aquarium",
            "parc",
            "bibliothèque",
            "médiathèque",
            "théâtre",
            "tramway",
            "métro",
            "bus",
        ] {
            if text.contains(&fold(topic)) {
                queries.push(format!("{topic} {place} horaires"));
            }
        }
    }
    (queries, pages)
}

pub(super) fn month(day: NaiveDate) -> String {
    let months = [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ];
    format!("{} {}", months[day.month0() as usize], day.year())
}

fn tastes(text: &str) -> Vec<&'static str> {
    let line = fold(text);
    let Some(value) = ["aime ", "j'aime ", "adore ", "passion : ", "loisirs : ", "gouts : ", "likes ", "loves "]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
    else {
        return vec![];
    };
    value
        .split([',', ';', '/'])
        .flat_map(|part| part.split(" et "))
        .filter_map(|s| {
            let s = s.trim().trim_end_matches('.');
            let s = ["la ", "le ", "les ", "l'", "the "].iter().find_map(|p| s.strip_prefix(p)).unwrap_or(s);
            match s {
                "jazz" => Some("jazz"),
                "rando" | "randonnee" | "randonnees" | "hiking" => Some("randonnée"),
                "f1" | "formule 1" => Some("Formule 1"),
                "aquarelle" => Some("aquarelle"),
                "photo" | "photographie" => Some("photographie"),
                "ceramique" | "poterie" => Some("céramique"),
                "lecture" | "lire" | "romans" => Some("romans"),
                _ if s.starts_with("romans de ") || s.starts_with("livres de ") => Some("romans"),
                "bd" | "bandes dessinees" => Some("bandes dessinées"),
                "theatre" => Some("théâtre"),
                "musique classique" => Some("musique classique"),
                "velo" => Some("vélo"),
                _ => None,
            }
        })
        .collect()
}

fn trip(destination: &str, start: NaiveDate, end: Option<NaiveDate>, today: NaiveDate) -> Option<Choice> {
    if !(0..=60).contains(&(start - today).num_days()) {
        return None;
    }
    let place = city(destination)?;
    let end = end.unwrap_or(start);
    if end < start {
        return None;
    }
    Some(Choice {
        proof: None,
        kind: "trip",
        query: format!("fêtes et jours fériés {place} {}", month(start)),
        window: Some((start, end)),
    })
}

fn personal(facts: &[String], today: NaiveDate) -> Vec<Choice> {
    let mut places = BTreeSet::new();
    let mut interests = BTreeSet::new();
    let mut out = vec![];
    for fact in facts {
        interests.extend(tastes(fact));
        if let Some((label, value)) = notebook::lexicon::split_label(fact) {
            if notebook::lexicon::label_key(&label) == "city" {
                places.insert(city(&value));
            }
        }
        let line = fold(fact);
        for prefix in ["vit a ", "j'habite a ", "habite a ", "lives in "] {
            if let Some(value) = line.strip_prefix(prefix) {
                places.insert(city(value.trim_end_matches('.')));
            }
        }
    }
    let place = if places.len() == 1 { places.pop_first().flatten() } else { None };
    if let Some(town) = &place {
        if matches!(today.weekday(), Weekday::Thu | Weekday::Fri) {
            let sat = today + Days::new(if today.weekday() == Weekday::Thu { 2 } else { 1 });
            let sun = sat + Days::new(1);
            out.push(Choice {
                proof: None,
                kind: "weekend",
                query: format!(
                    "sorties {town} {} {} {} {} concerts expositions marchés",
                    sat.day(),
                    month(sat),
                    sun.day(),
                    month(sun)
                ),
                window: Some((sat, sun)),
            });
        }
    }
    for taste in interests {
        let local = place.as_deref().unwrap_or("en ligne");
        let (query, dated) = match taste {
            "randonnée" | "vélo" if place.is_some() => {
                (format!("circuit {taste} {local} distance durée tourisme"), false)
            }
            "randonnée" | "vélo" => continue,
            "Formule 1" => (format!("prochain Grand Prix Formule 1 calendrier officiel {}", today.year()), true),
            "romans" | "bandes dessinées" => (format!("nouveautés {taste} éditeur {}", month(today)), false),
            "jazz" | "musique classique" => (format!("concert {taste} {local} {}", month(today)), true),
            _ => (format!("atelier {taste} {local} {}", month(today)), true),
        };
        out.push(Choice {
            proof: None,
            query,
            kind: "interest",
            window: dated.then_some((today + Days::new(1), today + Days::new(30))),
        });
    }
    out
}

// Use the existing calendar to decide relevance before spending anything.
// A server time zone alone says nothing about where the person lives.
fn seasonal(person: &crate::dates::Person, facts: &[String], today: NaiveDate) -> Vec<Choice> {
    use crate::dates::standard::{upcoming, Kind};
    let mut who = person.dates_for();
    let school = facts.iter().find_map(|line| {
        let line = fold(line);
        let zone @ ("a" | "b" | "c") = line.strip_prefix("vacances scolaires : zone ")? else { return None };
        Some(zone.to_uppercase())
    });
    if who.school_zone.is_none() && school.is_some() && person.country.is_empty() {
        who.country = Some("FR".into());
    }
    who.school_zone = who.school_zone.or(school);
    let mut out = vec![];
    for day in upcoming(&who, today, 14, "fr") {
        let query = match day.kind {
            Kind::School => {
                let Some(zone @ ("A" | "B" | "C" | "Corse")) = who.school_zone.as_deref() else { continue };
                format!("vacances scolaires zone {zone} {} calendrier officiel", day.date.year())
            }
            Kind::Holiday if person.country == "FR" && day.date <= today + Days::new(5) => {
                format!("jours fériés France {} service public", month(day.date))
            }
            Kind::ClockChange
                if person.country == "FR"
                    && who.zone == chrono_tz::Europe::Paris
                    && day.date <= today + Days::new(5) =>
            {
                format!("changement d’heure France {} service public", month(day.date))
            }
            _ => continue,
        };
        out.push(Choice {
            proof: None,
            kind: if day.kind == Kind::School { "school holidays" } else { day.kind.code() },
            query,
            window: Some((today, today + Days::new(14))),
        });
    }
    if person.country == "FR"
        && matches!(today.month(), 1 | 6)
        && facts.iter().any(|f| matches!(fold(f).as_str(), "aime les soldes" | "attend les soldes"))
    {
        out.push(Choice {
            proof: None,
            kind: "sales",
            query: format!("dates soldes France {} calendrier officiel", month(today)),
            window: Some((today, today + Days::new(14))),
        });
    }
    out
}

pub(super) fn choices(c: &Config, agent: &AgentConfig, now: f64, zone: Tz, turns: &[(String, String)]) -> Vec<Choice> {
    let name = &agent.name;
    if crate::agent_shared_memory::isolated_now(c, agent)
        || crate::agent_shared_memory::turned_off(c, name)
        || crate::vault::others_facing(c, name)
        || notebook::health_agent(c, name)
    {
        return vec![];
    }
    let today = today_of(zone, now);
    let mut out = vec![];
    let mut facts = vec![];
    let mut notes = vec![];
    let profile = crate::agent_runtime::profile::load_profile(c, agent);
    let reading = reading::model_supported(&profile.model.model);
    if profile.user_profile_enabled {
        for entry in crate::memory_edit::read_locked(&profile.profile_dir, "user").unwrap_or_default() {
            facts.extend(entry.lines().map(|s| s.trim().to_owned()));
        }
    }
    if notebook::enabled(c, name) && notebook::part_root(c, Part::Main).is_dir() {
        let soon = if reading { notebook::upcoming_dates(c, 14, false, today) } else { vec![] };
        for (path, page) in notebook::all_pages(c, Part::Main) {
            let lines = || page.sections().into_iter().flat_map(|(_, lines)| lines).map(|f| f.text);
            match page.kind().as_str() {
                "self" => facts.extend(lines()),
                "subject" | "area" if !path.contains(['<', '>', '@']) => notes.push((path, lines().take(40).collect())),
                "trip" if reading && !notebook::trip::cancelled(&page) => {
                    let (start, end) = notebook::trip::shown_dates(&page, today);
                    if let (Some(place), Some(start)) = (page.front.get("destination").and_then(Value::as_str), start) {
                        out.extend(trip(place, start, end, today));
                    }
                }
                "person"
                    if page.close()
                        && soon.iter().any(|d| {
                            d["path"] == path
                                && ["anniversaire", "fête", "birthday"]
                                    .iter()
                                    .any(|s| d["fact"].as_str().unwrap_or_default().to_lowercase().contains(s))
                        }) =>
                {
                    for taste in lines().flat_map(|text| tastes(&text)) {
                        out.push(Choice {
                            proof: None,
                            kind: "gift",
                            query: format!("idée cadeau {taste} coffret découverte"),
                            window: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    if reading && crate::calendar::reads(c, name) {
        let copy = crate::calendar::read(c);
        if copy
            .get("checked")
            .or_else(|| copy.get("at"))
            .and_then(Value::as_f64)
            .is_some_and(|at| (0.0..=DAY).contains(&(now - at)))
        {
            for event in copy.get("events").and_then(Value::as_array).into_iter().flatten() {
                if event["cancelled"] == true {
                    continue;
                }
                let title = fold(event["title"].as_str().unwrap_or_default());
                let Some(dest) =
                    ["voyage a ", "sejour a ", "trip to "].iter().find_map(|p| title.strip_prefix(p)).or_else(|| {
                        matches!(title.as_str(), "voyage" | "sejour" | "trip")
                            .then(|| event["location"].as_str())
                            .flatten()
                    })
                else {
                    continue;
                };
                let date = |key: &str| NaiveDate::parse_from_str(event[key].as_str()?.get(..10)?, "%Y-%m-%d").ok();
                if let Some(start) = date("start") {
                    out.extend(trip(dest, start, date("end"), today));
                }
            }
        }
    }
    let mut practical = practical::options(c, agent, now, zone, turns, &facts, &notes);
    practical.append(&mut out);
    let mut out = practical;
    if reading {
        out.extend(personal(&facts, today));
        out.extend(seasonal(&crate::dates::load(c), &facts, today));
    } else {
        out.retain(|item| item.local().is_some());
    }
    let mut seen = BTreeSet::new();
    let routines = crate::routines::list(c, None);
    out.retain(|item| {
        seen.insert(item.query.clone())
            && !routines.iter().any(|r| {
                r.enabled
                    && r.repeat != Some(0)
                    && r.frame.until.is_none_or(|t| t > now)
                    && practical::covered(item, &r.prompt)
            })
    });
    out.truncate(8);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 17).unwrap()
    }

    #[test]
    fn only_a_known_unambiguous_home_town_can_trigger_weekend_plans() {
        let home = ["Ville : Cluny".into()];
        for delta in 0..7 {
            let options = personal(&home, day() + Days::new(delta));
            assert_eq!(options.len(), usize::from(delta < 2));
            if let Some(choice) = options.first() {
                assert_eq!(choice.window, Some((day() + Days::new(2), day() + Days::new(3))));
            }
        }
        for text in [
            "Ville : Camille Martin",
            "Ville : Lyon chez Zoé",
            "Ville : Lyon, 12 rue du Lac",
            "Ville : Lyon https://example.com",
            "Soins à Lyon",
            "Ma sœur vit à Lyon",
        ] {
            assert!(personal(&[text.into()], day()).is_empty());
        }
        assert!(personal(&["Ville : Cluny".into(), "Ville : Lyon".into()], day()).is_empty());
    }

    #[test]
    fn practical_dates_require_a_relevant_calendar() {
        let person = crate::dates::Person::default();
        assert!(seasonal(&person, &[], day()).is_empty());
        let school = ["Vacances scolaires : zone A".to_owned()];
        assert_eq!(seasonal(&person, &school, day())[0].kind, "school holidays");
        assert!(seasonal(&person, &school, day() - Days::new(22)).is_empty());
        let france =
            crate::dates::Person { country: "FR".into(), time_zone: "Europe/Paris".into(), ..Default::default() };
        assert!(seasonal(&france, &[], day() + Days::new(5)).iter().any(|c| c.kind == "holiday"));
        assert!(seasonal(&france, &[], NaiveDate::from_ymd_opt(2027, 3, 26).unwrap())
            .iter()
            .any(|c| c.kind == "clock_change"));
    }

    #[test]
    fn only_public_topics_leave_the_notebook() {
        let facts = [
            "Aime le jazz et la rando",
            "N’aime pas la F1",
            "Suivi médical à Paris",
            "Aime le jazz avec Camille",
            "Ville : Lyon",
        ]
        .map(str::to_string);
        let options = personal(&facts, day());
        assert_eq!(options.len(), 3);
        assert!(options.iter().all(|c| c.query.contains("Lyon") && !c.query.contains("Camille")));
        assert_eq!(tastes("Aime l’aquarelle"), ["aquarelle"]);
        assert_eq!(tastes("Aime les romans de Camille"), ["romans"]);
        assert!(tastes("Aime le jazz avec Camille").is_empty());
        let (queries, pages) = public_targets("Visite du musée avec Camille · cabinet médical, Lyon");
        assert!(queries.is_empty() && pages.is_empty());
        assert!(tastes("Aime le jazz@entreprise.com").is_empty());
        assert!(trip("Da Nang avec Camille", day(), None, day()).is_none());
        assert!(trip("Da Nang", day(), None, day() + Days::new(1)).is_none());
        assert_eq!(
            trip("Da Nang", day() + Days::new(48), None, day()).unwrap().query,
            "fêtes et jours fériés Da Nang février 2027"
        );
    }
}
