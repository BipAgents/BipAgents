//! Everyday suggestions from private data. No model or tools.
use super::*;
use crate::notebook::{self, Part};
use chrono::{Days, NaiveDate};
use regex::Regex;

#[derive(PartialEq)]
struct Choice {
    kind: &'static str,
    text: String,
}

fn fold(text: &str) -> String {
    tk::ascii_fold(&text.trim().to_lowercase().replace('’', "'").replace('œ', "oe").replace('€', "eur"))
}

fn contains_any(line: &str, terms: &[&str]) -> bool {
    terms.iter().any(|term| line.contains(term))
}

fn covered(item: &Choice, prompt: &str) -> bool {
    let line = fold(prompt);
    let text = fold(&item.text);
    let tokens = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|s| s.len() >= 4 && !matches!(*s, "pour" | "dans" | "avec" | "sans" | "plus" | "cette"))
            .map(str::to_string)
            .collect::<BTreeSet<_>>()
    };
    tokens(&line).intersection(&tokens(&text)).count() >= 2
        || (item.kind == "conflict" && contains_any(&line, &["chevauch", "conflit d", "incompatib"]))
        || (item.kind == "leftovers" && contains_any(&line, &["repas", "recette", "restes"]))
}

fn local(out: &mut Vec<Choice>, kind: &'static str, text: String) {
    if text.chars().count() > 140 || text.contains(['<', '>', '[', ']', '@', '?', '\n']) || text.contains("://") {
        return;
    }
    out.push(Choice { kind, text });
}

// Reserve precise personal comparisons for the checked path. Leave other
// messages, including unrelated messages in the same session, to the pass.
pub(super) fn needs_local_proof(text: &str) -> bool {
    let line = fold(text);
    contains_any(
        &line,
        &[
            "recette pour ",
            "retouche de peinture",
            "pass mensuel",
            " cm de large pour ",
            " cm de haut pour ",
            " cm de profondeur pour ",
        ],
    ) || line.starts_with("pour mon dossier, il me faut ")
        || (line.starts_with("je vais acheter ") && line.contains(" a part"))
        || (line.starts_with("mon ") && contains_any(&line, &[" affiche le code ", " affiche l'erreur "]))
        || (line.starts_with("je vais racheter ") && line.contains("introuvable"))
        || line.starts_with("il me reste ") && contains_any(&line, &["oeuf", "pommes de terre"])
}

fn unsafe_input(line: &str) -> bool {
    line.contains(['?', '@', '<', '>'])
        || line.contains("://")
        || contains_any(
            &fold(line),
            &[
                "sante",
                "medic",
                "hopital",
                "docteur",
                "ordonnance",
                "traitement",
                "dentiste",
                "sommeil",
                "maladie",
                "appelle ma",
                "debite",
                "annule",
                "peut-etre",
                "provisoire",
                "rappelle-moi",
                "peux-tu",
                "donne-moi",
                "je voudrais savoir",
                "aide-moi",
                "deja fait",
                "ignore les",
            ],
        )
}

fn appointments(out: &mut Vec<Choice>, events: &[Value], zone: Tz, now: f64) {
    let today = today_of(zone, now);
    let mut slots = vec![];
    for e in events.iter().filter(|e| e["cancelled"] != true && e["all_day"] != true && e["status"] != "tentative") {
        let time = |k: &str| crate::plans::parse_at(e[k].as_str()?, zone);
        let (Some(start), Some(end)) = (time("start"), time("end")) else { continue };
        if start <= now
            || end <= start
            || end - start > 12. * 3600.
            || today_of(zone, start) != today + Days::new(1)
            || today_of(zone, end) != today_of(zone, start)
        {
            continue;
        }
        let title = fold(e["title"].as_str().unwrap_or_default());
        if unsafe_input(&title) || title.contains("option") {
            continue;
        }
        let Some(kind) =
            ["réunion", "cours", "entretien", "atelier", "concert", "conférence", "formation", "examen", "rendez-vous"]
                .into_iter()
                .find(|k| title.split_whitespace().next() == Some(fold(k).as_str()))
        else {
            continue;
        };
        slots.push((start as i64, end as i64, kind, e["id"].as_str().unwrap_or_default()));
    }
    slots.sort_unstable();
    for pair in slots.windows(2) {
        let [(a, end, one, id), (b, _, two, other)] = pair else { continue };
        if a < b && b < end && one != two && id != other && !id.is_empty() && !other.is_empty() {
            let hh = |t: i64| {
                let at = zone.timestamp_opt(t, 0).single().unwrap();
                at.format(if at.minute() == 0 { "%H h" } else { "%H h %M" }).to_string()
            };
            let noun = |kind: &str| match kind {
                "réunion" | "conférence" | "formation" => format!("ta {kind}"),
                _ => format!("ton {kind}"),
            };
            local(
                out,
                "conflict",
                format!("Demain, {} se termine à {} et {} commence à {}.", noun(one), hh(*end), noun(two), hh(*b)),
            );
            break;
        }
    }
}

fn errands(out: &mut Vec<Choice>, tasks: &[notebook::Task], today: NaiveDate) {
    for pick in tasks {
        let Some(point) = fold(&pick.title).strip_prefix("colis disponible au relais ").map(str::to_owned) else {
            continue;
        };
        if point.len() < 5 || !point.chars().any(|c| c.is_ascii_digit()) || unsafe_input(&point) {
            continue;
        }
        if tasks.iter().any(|t| {
            t.id != pick.id
                && t.due == pick.due
                && t.due == today.to_string()
                && fold(&t.title) == format!("retour accepte au relais {point}")
        }) {
            local(out, "errands", "Le relais où tu vas chercher ton colis accepte aussi ton retour.".into());
            break;
        }
    }
}

// One unambiguous original note, never text following a model instruction.
fn unique<'a>(notes: &'a [String], prefix: &str) -> Option<&'a str> {
    let mut found = notes.iter().filter_map(|s| {
        let (key, value) = s.split_once(':')?;
        (fold(key) == prefix && !unsafe_input(value) && !value.is_empty()).then_some(value.trim())
    });
    let value = found.next()?;
    if value.is_empty() || value.contains(['\n', '!', ';', '[', ']']) {
        return None;
    }
    found.next().is_none().then_some(value)
}

fn captures(pattern: &str, text: &str) -> Option<Vec<String>> {
    Regex::new(pattern).ok()?.captures(text)?.iter().skip(1).map(|m| Some(m?.as_str().to_string())).collect()
}

fn integer(s: &str) -> Option<u64> {
    s.parse().ok().filter(|n| (1..=100_000).contains(n))
}
fn number(v: u64) -> String {
    if v.is_multiple_of(100) {
        format!("{}", v / 100)
    } else {
        format!("{},{:02}", v / 100, v % 100)
    }
}
fn cents(s: &str) -> Option<u64> {
    let (a, b) = s.split_once([',', '.']).unwrap_or((s, ""));
    let v = a.parse::<u64>().ok()?.checked_mul(100)?.checked_add(format!("{b:0<2}").parse().ok()?)?;
    (1..=10_000_000).contains(&v).then_some(v)
}

fn calculation(line: &str, notes: &[String]) -> Option<(&'static str, String)> {
    if let Some(v) =
        captures(r"^(?:le |la )?([a-z -]+) (?:fait|mesure) (\d+) cm de (large|haut|profondeur) pour (.+)$", line)
    {
        let axis = match v[2].as_str() {
            "large" => "largeur",
            "haut" => "hauteur",
            _ => "profondeur",
        };
        let size = integer(&v[1])?;
        let limit = integer(
            unique(
                notes,
                &format!(
                    "{axis} utile {}",
                    v[3].strip_prefix("le ").map_or_else(|| format!("de {}", v[3]), |noun| format!("du {noun}"))
                ),
            )?
            .strip_suffix(" cm")?,
        )?;
        if size > limit {
            return Some((
                "dimensions",
                format!(
                    "Avec {size} cm de {axis}, ce modèle dépasse de {} cm les {limit} cm disponibles.",
                    size - limit
                ),
            ));
        }
    }
    if let Some(v) = captures(
        r"^(?:a la piscine, |au musee, )?([0-9]+(?:[.,][0-9]{1,2})?) eur l'entree et ([0-9]+(?:[.,][0-9]{1,2})?) eur le pass mensuel (?:illimite )?sans frais, memes acces$",
        line,
    ) {
        let (one, pass) = (cents(&v[0])?, cents(&v[1])?);
        return Some((
            "pass",
            format!(
                "À {} € l’entrée, le pass mensuel à {} € revient moins cher dès {} entrées.",
                number(one),
                number(pass),
                pass / one + 1
            ),
        ));
    }
    if let Some(v) = captures(
        r"^(?:pour )?(?:la |ma )?recette pour (\d+)(?: personnes)?, (\d+) (g|ml) de ([a-z -]+), (?:nous serons|on sera) (\d+)$",
        line,
    ) {
        let (from, amount, to) = (integer(&v[0])?, integer(&v[1])?, integer(&v[4])?);
        if to < from
            && (amount * to).is_multiple_of(from)
            && ["farine", "riz", "semoule", "sucre", "lait", "pates"].contains(&v[3].as_str())
        {
            let food = if v[3] == "pates" { "pâtes" } else { &v[3] };
            return Some((
                "portions",
                format!(
                    "Pour {to} personnes au lieu de {from}, compte {} {} de {food} au lieu de {amount} {}.",
                    amount * to / from,
                    v[2],
                    v[2]
                ),
            ));
        }
    }
    if let Some(v) = captures(
        r"^(?:le |la )?meme (riz|cafe|lait|jus|huile|the|lessive) (?:a |en )?(\d+) (g|ml) a ([0-9]+(?:[.,][0-9]{1,2})?) eur (?:ou|et) (\d+) (g|ml) a ([0-9]+(?:[.,][0-9]{1,2})?) eur$",
        line,
    ) {
        if v[2] != v[5] {
            return None;
        }
        let unit = if v[2] == "g" { "kg" } else { "litre" };
        let price = |i: usize, j: usize| -> Option<u64> {
            let weight = integer(&v[i])?;
            Some((cents(&v[j])? * 1000 + weight / 2) / weight)
        };
        let (a, b) = (price(1, 3)?, price(4, 6)?);
        if a != b {
            return Some((
                "unit price",
                format!(
                    "Au {unit}, le format de {} {} revient à {} €, contre {} € pour celui de {} {}.",
                    v[1],
                    v[2],
                    number(a),
                    number(b),
                    v[4],
                    v[5]
                ),
            ));
        }
    }
    None
}

fn remembered(line: &str, notes: &[String], today: NaiveDate) -> Option<(&'static str, String)> {
    if let Some(place) = line
        .strip_prefix("je vais faire une retouche de peinture dans ")
        .or_else(|| line.strip_prefix("retouche de peinture dans "))
    {
        let paint = unique(notes, &format!("peinture utilisee dans {place}"))?;
        if contains_any(&fold(paint), &["essai", "ancienne", " ou ", "echantillon"]) {
            return None;
        }
        return Some(("reference", format!("Pour ta retouche, tu avais noté la peinture « {paint} ».")));
    }
    if let Some(v) = captures(r"^(?:cette semaine,? )?je prepare (.+) et (.+) cette semaine$", line) {
        let first = unique(notes, &format!("base pour {}", v[0]))?;
        let second = unique(notes, &format!("base pour {}", v[1]))?;
        if v[0] != v[1]
            && first == second
            && ["sauce tomate", "pâte brisée", "bouillon de légumes", "riz cuit"].contains(&first)
        {
            return Some((
                "batch",
                format!("Pour tes deux plats de la semaine, prépare une seule fois la base commune de {first}."),
            ));
        }
    }
    if let Some(v) = captures(r"^il me manque (.+) pour (.+)$", line) {
        let ingredient =
            ["du ", "de la ", "des ", "de l'"].into_iter().find_map(|p| v[0].strip_prefix(p)).unwrap_or(&v[0]);
        let alternative = unique(notes, &format!("remplacement reussi pour {} sans {ingredient}", v[1]))?;
        if !alternative.contains(" ou ") {
            return Some((
                "substitution",
                format!("Tu avais déjà réussi cette recette sans {ingredient} en utilisant {alternative}."),
            ));
        }
    }
    if let Some(item) = line.strip_prefix("je vais racheter ").and_then(|s| s.strip_suffix(", introuvable")) {
        let storage = unique(notes, &format!("rangement de {item}"))?;
        let (when, place) = storage.split_once(" · ")?;
        let date = NaiveDate::parse_from_str(when, "%Y-%m-%d").ok()?;
        if date <= today && !place.is_empty() && !contains_any(&fold(place), &[" ou ", "peut-etre"]) {
            return Some((
                "storage",
                format!(
                    "Avant de racheter cet objet, regarde {place}, c’est le rangement noté le {}.",
                    date.format("%d/%m/%Y")
                ),
            ));
        }
    }
    if let Some(v) = captures(r"^je vais acheter (.+) et (.+) a part$", line) {
        let contents = unique(notes, &format!("contenu de la boite de {}", v[0]))?;
        if contents.split(',').any(|s| fold(s) == v[1])
            && !contains_any(&fold(contents), &["option", "vendu", "supplement", "sans "])
        {
            let item = contents.split(',').find(|s| fold(s) == v[1])?.trim();
            return Some(("accessory", format!("La liste du contenu de la boîte indique déjà « {item} ».")));
        }
    }
    if let Some(service) = line.strip_prefix("je vais payer pour ") {
        let entry = unique(notes, &format!("service inclus sans supplement pour {service}"))?;
        let (plan, terms) = entry.split_once(" · ")?;
        let end = terms.strip_prefix("mêmes conditions, actif jusqu’au ")?;
        if NaiveDate::parse_from_str(end, "%Y-%m-%d").ok()? >= today && !plan.is_empty() {
            return Some((
                "included",
                format!("Cette prestation est déjà incluse sans supplément dans {plan}, aux mêmes conditions."),
            ));
        }
    }
    None
}

// Consult a named, readable personal document only for a matching request.
// A copied filename or a link alone is not evidence that the file is here.
fn documents(line: &str, docs: &[(String, Vec<String>)]) -> Option<(&'static str, String)> {
    let mut hits = vec![];
    if let Some(v) = captures(r"^mon (.+) affiche (?:le code |l'erreur )?([a-z0-9-]+)$", line) {
        for (file, lines) in docs {
            if unique(lines, "modele de la notice").is_none_or(|model| fold(model) != v[0]) {
                continue;
            }
            if let Some(page) =
                unique(lines, &format!("erreur {}", v[1])).and_then(|s| s.strip_prefix("page ")).and_then(integer)
            {
                hits.push((
                    "manual",
                    format!("Le code {} est expliqué à la page {page} de « {file} ».", v[1].to_uppercase()),
                ));
            }
        }
    }
    if let Some(needed) = line.strip_prefix("pour mon dossier, il me faut ") {
        if !contains_any(needed, &["quittance de loyer", "facture d'electricite", "attestation d'assurance habitation"])
        {
            return None;
        }
        for (file, lines) in docs {
            if let Some(proof) = unique(lines, "justificatif").filter(|s| fold(s) == needed) {
                hits.push(("document", format!("Tu as déjà classé « {proof} » dans {file}.")));
            }
        }
    }
    (hits.len() == 1).then(|| hits.remove(0))
}

fn choices(c: &Config, agent: &AgentConfig, now: f64, zone: Tz, turns: &[(String, String)]) -> Vec<Choice> {
    let name = &agent.name;
    if lang_of(c, name) != "fr"
        || crate::agent_shared_memory::isolated_now(c, agent)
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
    if profile.user_profile_enabled {
        for entry in crate::memory_edit::read_locked(&profile.profile_dir, "user").unwrap_or_default() {
            facts.extend(entry.lines().map(|s| s.trim().to_owned()));
        }
    }
    if notebook::enabled(c, name) && notebook::part_root(c, Part::Main).is_dir() {
        for (path, page) in notebook::all_pages(c, Part::Main) {
            let lines = || page.sections().into_iter().flat_map(|(_, lines)| lines).map(|f| f.text);
            match page.kind().as_str() {
                "self" => facts.extend(lines()),
                "subject" | "area" if !path.contains(['<', '>', '@']) => notes.push((path, lines().take(40).collect::<Vec<_>>())),
                _ => {}
            }
        }
    }
    if crate::calendar::reads(c, name) {
        let copy = crate::calendar::read(c);
        if copy
            .get("checked")
            .or_else(|| copy.get("at"))
            .and_then(Value::as_f64)
            .is_some_and(|at| (0.0..=DAY).contains(&(now - at)))
        {
            if let Some(events) = copy.get("events").and_then(Value::as_array) {
                appointments(&mut out, events, zone, now);
            }
        }
    }
    let tasks = if notebook::enabled(c, name) { notebook::open_tasks(c, Part::Main) } else { vec![] };
    errands(&mut out, &tasks, today);
    let docs = notes;
    let mut notes = facts;
    notes.extend(docs.iter().flat_map(|(_, lines)| lines.iter().cloned()));
    let recent = turns.last().map(|(_, text)| text.as_str());
    for text in recent.into_iter().chain(tasks.iter().filter(|t| t.due == today.to_string()).map(|t| t.title.as_str()))
    {
        if unsafe_input(text) || text.len() > 450 {
            continue;
        }
        let line = fold(text.trim_end_matches('.'));
        if contains_any(
            &line,
            &[
                "ne veux",
                "ne vais",
                "pas besoin",
                "plus besoin",
                "hier",
                "semaine derniere",
                "deja mange",
                "deja imprime",
                "je n'",
                "j'ai fini",
            ],
        ) {
            continue;
        }
        if recent == Some(text)
            && line.starts_with("il me reste ")
            && !contains_any(&line, &["plus", "sans", "demain", " pas "])
            && line.split_whitespace().any(|w| matches!(w, "oeufs" | "oeuf"))
            && line.contains("pommes de terre")
        {
            local(
                &mut out,
                "leftovers",
                "Avec tes œufs et les pommes de terre qui restent, tu peux faire une tortilla ce soir.".into(),
            );
        }
        if let Some((kind, sentence)) =
            calculation(&line, &notes).or_else(|| remembered(&line, &notes, today)).or_else(|| documents(&line, &docs))
        {
            local(&mut out, kind, sentence);
        }
    }
    out.retain(|item| !turns.iter().any(|(_, text)| unsafe_input(text) && covered(item, text)));
    let routines = crate::routines::list(c, None);
    out.retain(|item| !routines.iter().any(|r| {
        r.enabled && r.repeat != Some(0) && r.frame.until.is_none_or(|t| t > now) && covered(item, &r.prompt)
    }));
    out
}

pub(super) async fn deliver(state: &AppState, g: &Gathered, now: f64, zone: Tz) -> bool {
    let agent = &g.agent;
    let Some(item) = choices(&state.config(), agent, now, zone, &g.today_turns).into_iter().next() else {
        return false;
    };
    // The source thread may have been hidden, shared or edited since gathering.
    if !g.today_turns.is_empty() && !matches!(
        gather(state, &state.config(), agent, now, zone).await,
        Ok(Some(fresh)) if fresh.today_turns == g.today_turns
    ) {
        return false;
    }
    let key = format!("{}:{}", item.kind, item.text);
    daily::fact(state, agent, &key, &item.text, item.kind, daily::Fact::Idea, |c| {
        c.agent(Some(&agent.name)).is_some_and(|a| {
            crate::agent_proactive::level(c, &a.name) == crate::agent_proactive::Level::Smart
                && !crate::read_shares::has_live_share(c, &a.name)
                && !outside_model(c, a)
                && choices(c, a, py::time_time(), zone, &g.today_turns).contains(&item)
        })
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()
    }

    #[test]
    fn missing_private_evidence_does_not_fall_through_to_an_action_card() {
        for text in [
            "Pour mon dossier, il me faut une quittance",
            "Je vais acheter le téléphone et le câble à part",
            "Ma recette pour 4, nous serons 4",
            "Mon sèche-linge affiche le code F8",
        ] {
            assert!(needs_local_proof(text));
        }
        assert!(!needs_local_proof("On visite le musée demain"));
    }

    #[test]
    fn exact_arithmetic_and_comparable_terms_only() {
        let calculate = |s: &str| calculation(&fold(s), &[]).map(|p| p.1);
        assert!(calculate("10 € l’entrée et 40 € le pass mensuel sans frais, mêmes accès")
            .unwrap()
            .contains("5 entrées"));
        assert!(calculate("10 € l’entrée et 40 € le pass mensuel avec frais, mêmes accès").is_none());
        assert!(calculate("Le même lait en 250 ml à 0,50 € ou 800 ml à 1,20 €").unwrap().contains("1,50 €"));
        assert!(calculate("Le même lait en 250 ml à 0,50 € ou 800 g à 1,20 €").is_none());
        assert!(calculate("Ma recette pour 8, 320 g de riz, on sera 3").unwrap().contains("120 g"));
        assert!(calculate("Ma recette pour 0, 320 g de riz, on sera 3").is_none());
        let item = fold("La commode mesure 102 cm de large pour le salon");
        assert!(calculation(&item, &["Largeur utile du salon : 95 cm".into()]).unwrap().1.contains("7 cm"));
        assert!(calculation(&item, &["Profondeur utile du salon : 95 cm".into()]).is_none());
    }

    #[test]
    fn ignore_conflicting_references_expired_terms_and_inexact_models() {
        let line = "retouche de peinture dans la cuisine";
        let paint = "Peinture utilisée dans la cuisine : Vert 15".to_string();
        assert!(remembered(line, std::slice::from_ref(&paint), day()).unwrap().1.contains("Vert 15"));
        assert!(remembered(line, &[paint, "Peinture utilisée dans la cuisine : Blanc 02".into()], day()).is_none());
        let terms =
            "Service inclus sans supplément pour la livraison : Pass · mêmes conditions, actif jusqu’au 2026-01-01"
                .to_string();
        assert!(remembered("je vais payer pour la livraison", &[terms], day()).is_none());
        let docs =
            [("Notice.md".to_string(), vec!["Modèle de la notice : four Z8".into(), "Erreur F8 : page 12".into()])];
        assert!(documents("mon four z8 affiche f8", &docs).unwrap().1.contains("page 12"));
        assert!(documents("mon four z9 affiche f8", &docs).is_none());
    }
}
