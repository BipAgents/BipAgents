//! The real movement of a gym exercise in an agent's page (Alex 28/12: « faire des schémas pour le sport »). The agent
//! writes `<div data-exo="front plank"></div>`; the page gets a still picture of it, its working muscles coloured, and
//! at a tap the movement in 3D (pagekit/exo.js, then vendor/exo-player.js). 682 exercises, a man's and a woman's body:
//! talktofit-3d-exercises (MIT), its machines from gym3d (MIT), made ours by scripts/exercises/pack.py.
//!
//! Their files (80 MB) are in one file of a GitHub release of our own; the program holds only `assets/exercises.txt`:
//! the names, and each file's place in it and SHA-256. A place asks for the few it needs (a range), checks them, keeps
//! [`CACHE_BYTES`] of them at most. The phone never asks anyone but its place, through the maps' door, which lets
//! numbers through (`tiles/exo/0/<x>/<y>.pbf`, map_tiles.rs): the two numbers are 40 bits of the file's SHA-256, so an
//! address never means another file, and only the catalogue's files exist.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use regex::Regex;
use serde_json::{json, Map};
use sha2::Digest;

use crate::config::Config;
use crate::tools_knowledge as tk;

pub const RELEASES: &str = "https://github.com/BipAgents/BipAgents/releases/download";
pub const CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// Different names read in one page: a session has a dozen.
const NAMES: usize = 200;
/// Different exercises with their picture in one page; the next ones ask for it when it opens.
const STILLS: usize = 24;
/// The whole wait for a page's pictures; what is not here by then comes when the page opens.
const STILLS_WAIT: Duration = Duration::from_secs(8);

struct File {
    sha: &'static str,
    at: usize,
    len: usize,
}

struct Exercise {
    name: &'static str,
    words: HashSet<String>,
    /// The doors of: the man's movement, the woman's, his still, hers.
    doors: Vec<String>,
}

struct Catalogue {
    release: &'static str,
    exercises: Vec<Exercise>,
    files: HashMap<String, File>,
    /// Each plain name (`plain`), the usual ones first: its exercise.
    named: HashMap<String, usize>,
    /// In how many exercises a word is.
    known: HashMap<String, usize>,
}

static CATALOGUE: LazyLock<Catalogue> = LazyLock::new(|| {
    let mut lines = include_str!("../assets/exercises.txt").lines().skip(1);
    let release = lines.next().unwrap_or_default();
    let (mut exercises, mut files, mut known, mut at) = (Vec::<Exercise>::new(), HashMap::new(), HashMap::new(), 0);
    let mut file = |entry: &'static str| {
        let (sha, len) = entry.split_once(':').unwrap_or((entry, "0"));
        let (door, len) = (door(sha), len.parse().unwrap_or(0));
        files.insert(door.clone(), File { sha, at, len });
        at += len;
        door
    };
    for line in lines {
        let mut parts = line.split('|');
        let name = parts.next().unwrap_or_default();
        let doors: Vec<String> = parts.map(&mut file).collect();
        if doors.is_empty() {
            file(name); // one the exercises share
            continue;
        }
        let words = words(name);
        words.iter().for_each(|w| *known.entry(w.clone()).or_insert(0) += 1);
        exercises.push(Exercise { name, words, doors });
    }
    let mut named: HashMap<String, usize> = exercises.iter().enumerate().rev().map(|(i, e)| (plain(e.name), i)).collect();
    for (bare, usual) in USUAL {
        named.extend(exercises.iter().position(|e| e.name == usual).map(|i| (bare.to_string(), i)));
    }
    Catalogue { release, exercises, files, named, known }
});

fn door(sha: &str) -> String {
    let n = u64::from_str_radix(sha.get(..10).unwrap_or_default(), 16).unwrap_or(0) % 1_000_000_000_000;
    format!("{}/{}", n / 1_000_000, n % 1_000_000)
}

/// Other ways to write the catalogue's words, whole words, in this order.
const SAME: [(&str, &str); 33] = [
    ("body weight", "bodyweight"), ("air squat", "bodyweight squat"), ("press up", "push up"), ("pressup", "push up"),
    ("pushup", "push up"), ("pullup", "pull up"), ("chinup", "chin up"), ("situp", "sit up"), ("stepup", "step up"),
    ("ab wheel rollout", "suspension kneeling rollout"), ("db", "dumbbell"), ("bb", "barbell"), ("kb", "kettlebell"),
    ("trx", "suspension"), ("swiss ball", "stability ball"), ("exercise ball", "stability ball"),
    ("resistance band", "band"), ("banded", "band"), ("rdl", "romanian deadlift"), ("ohp", "overhead press"),
    ("shoulder press", "overhead press"), ("military press", "overhead press"), ("one arm", "single arm"),
    ("one leg", "single leg"), ("single legged", "single leg"), ("legged", "leg"), ("skull crusher", "skullcrusher"),
    ("flye", "fly"), ("laying", "lying"), ("calve", "calf"), ("woodchopper", "wood chopper"),
    ("woodchop", "wood chopper"), ("farmer walk", "farmer carry"),
];

/// What a bare name means: the everyday form first.
const USUAL: [(&str, &str); 64] = [
    ("squat", "Bodyweight Squat"), ("back squat", "Barbell Squat"), ("lunge", "Forward Lunge"),
    ("reverse lunge", "Bodyweight Reverse Lunge"), ("side lunge", "Bodyweight Alternating Lateral Lunge"),
    ("lateral lunge", "Bodyweight Alternating Lateral Lunge"), ("step up", "Bodyweight Step-Up"),
    ("plank", "Front Plank on Elbows"), ("front plank", "Front Plank on Elbows"), ("forearm plank", "Front Plank on Elbows"), ("elbow plank", "Front Plank on Elbows"),
    ("high plank", "Hand Plank"), ("side plank", "Elbow Side Plank"), ("knee push up", "Bodyweight Knee Push Ups"),
    ("bench press", "Barbell Bench Press"), ("incline bench press", "Barbell Incline Bench Press"),
    ("deadlift", "Barbell Deadlift"), ("romanian deadlift", "Barbell Romanian Deadlift"),
    ("bent over row", "Barbell Bent Over Row"), ("row", "Barbell Bent Over Row"), ("dumbbell row", "Dumbbell Row Unilateral"),
    ("dumbbell bent over row", "Dumbbell Row Bilateral"), ("bent over dumbbell row", "Dumbbell Row Bilateral"),
    ("barbell row", "Barbell Bent Over Row"), ("cable crossover", "Cable Pec Fly"), ("seated row", "Machine Seated Cable Row"),
    ("seated cable row", "Machine Seated Cable Row"), ("cable row", "Machine Seated Cable Row"),
    ("band pull down", "Band Kneeling Pulldown"), ("overhead press", "Standing Dumbbell Overhead Press"),
    ("dumbbell overhead press", "Standing Dumbbell Overhead Press"), ("lateral raise", "Dumbbell Lateral Raise"),
    ("side raise", "Dumbbell Lateral Raise"), ("front raise", "Dumbbell Front Raise"), ("curl", "Dumbbell Curl"),
    ("bicep curl", "Dumbbell Curl"), ("dumbbell bicep curl", "Dumbbell Curl"), ("band bicep curl", "Band Curl"),
    ("barbell bicep curl", "Barbell Curl"), ("hammer curl", "Dumbbell Hammer Curl"), ("tricep pushdown", "Cable Rope Pushdown"),
    ("tricep dip", "Bench Dips"), ("dip", "Parallel Bar Dips"), ("face pull", "Cable Rope Face Pulls"),
    ("hip thrust", "Barbell Hip Thrust"), ("leg press", "Machine Leg Press"), ("leg extension", "Machine Leg Extension"),
    ("leg curl", "Seated Leg Curl"), ("calf raise", "Standing Calf Raise (Machine)"), ("chest fly", "Dumbbell Chest Fly"),
    ("cable fly", "Cable Pec Fly"), ("chest press", "Machine Chest Press"), ("reverse fly", "Dumbbell Rear Delt Fly"),
    ("bent over reverse fly", "Dumbbell Rear Delt Fly"), ("rear delt fly", "Dumbbell Rear Delt Fly"),
    ("tricep extension", "Dumbbell Seated Overhead Tricep Extension"), ("kneeling push up", "Bodyweight Knee Push Ups"),
    ("leg raise", "Lying Straight Leg Raise"), ("russian twist", "Bodyweight Russian Twist"), ("cat cow", "Cat Camel"),
    ("donkey kick", "Quadruped Bent Knee Hip Extension"), ("running", "Treadmill Run"),
    ("dumbbell lunge", "Dumbbell Alternating Forward Lunge"), ("bodyweight lunge", "Forward Lunge"),
];

/// Lower case, no accent, plain words in the singular, in the catalogue's own words.
fn plain(name: &str) -> String {
    #[cfg(test)]
    tests::WORK.with(|w| w.set((w.get().0 + 1, w.get().1)));
    let text = tk::ascii_fold(name).to_lowercase().replace(['\'', '’'], "");
    let words = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let words = words.map(|w| match w {
        "ups" => "up",
        _ if ["ches", "shes", "sses"].iter().any(|end| w.ends_with(end)) => &w[..w.len() - 2],
        _ if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") => &w[..w.len() - 1],
        _ => w,
    });
    let mut text = format!(" {} ", words.collect::<Vec<_>>().join(" "));
    for (other, ours) in SAME {
        if text.contains(other) {
            text = text.replace(&format!(" {other} "), &format!(" {ours} "));
        }
    }
    text.trim().to_string()
}

fn words(name: &str) -> HashSet<String> {
    words_of(&plain(name))
}

fn words_of(plain: &str) -> HashSet<String> {
    plain
        .split(' ')
        .filter(|w| !matches!(*w, "" | "the" | "a" | "on" | "with" | "and" | "to" | "of" | "exercise" | "hold"))
        .map(str::to_string)
        .collect()
}

/// The exercise a name means (its place in the catalogue), else the three closest names. Rare words count more; a
/// name with a word the exercise has not (but « standing ») is never guessed.
fn find(name: &str) -> Result<usize, Vec<&'static str>> {
    let c = &*CATALOGUE;
    let plain = plain(name);
    c.named.get(&plain).copied().map_or_else(|| guess_of(&plain), Ok)
}

fn guess_of(plain: &str) -> Result<usize, Vec<&'static str>> {
    let c = &*CATALOGUE;
    #[cfg(test)]
    tests::WORK.with(|w| w.set((w.get().0, w.get().1 + 1)));
    let asked = words_of(plain);
    let weight = |w: &String| ((c.exercises.len() + 1) as f64 / c.known.get(w).map_or(0.5, |n| *n as f64)).ln();
    let total = |words: &HashSet<String>| words.iter().map(weight).sum::<f64>();
    let mut scores: Vec<(f64, usize)> = c
        .exercises
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let both: f64 = asked.intersection(&e.words).map(weight).sum();
            (2.0 * both / (total(&asked) + total(&e.words)).max(f64::MIN_POSITIVE), i)
        })
        .collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    match scores.first() {
        Some((score, i)) if *score > 0.7 && asked.iter().all(|w| w == "standing" || c.exercises[*i].words.contains(w)) => Ok(*i),
        _ => Err(scores.iter().take(3).filter(|s| s.0 > 0.3).map(|s| c.exercises[s.1].name).collect()),
    }
}

static TAGGED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bdata-exo\s*=\s*(?:"([^"<>]{1,80})"|'([^'<>]{1,80})')"#).expect("valid regex"));
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<script\b[^>]*>(.*?)</script\s*>").expect("valid regex"));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"\\\n<>]{3,80})"|'([^'\\\n<>]{3,80})'"#).expect("valid regex"));
static WOMAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\bdata-sex\s*=\s*["']?[fw]"#).expect("valid regex"));

/// A page's exercises: those its tags name (guessed when close), and those its scripts
/// quote, whose data may draw such tags (guessed only from the catalogue's own words: a script may quote thousands of texts).
#[derive(Default)]
pub struct Asked {
    /// 0: the man's body, 1: the woman's.
    sex: usize,
    /// As written, and what it means; each name once.
    names: Vec<(String, Option<usize>)>,
}

/// Read once for a page being saved: for `prepare`, then `seed`.
pub fn asked(html: &str) -> Asked {
    if !html.contains("data-exo") {
        return Asked::default();
    }
    let mut out: Vec<(String, Option<usize>)> = Vec::new();
    let mut guesses = NAMES;
    let mut add = |found: regex::Captures, guess: bool| {
        if out.len() >= NAMES {
            return;
        }
        let name = tk::squeeze(found.get(1).or(found.get(2)).map_or("", |m| m.as_str())).to_lowercase();
        // a name a script puts together (`${e.exo}`, `' + e.exo + '`) is in its data
        if !name.contains(['$', '+', '{']) && !out.iter().any(|(n, _)| *n == name) {
            let plain = plain(&name);
            let mut means = CATALOGUE.named.get(&plain).copied();
            if means.is_none() && (guess || guesses > 0 && words_of(&plain).iter().all(|w| CATALOGUE.known.contains_key(w))) {
                guesses = guesses.saturating_sub(1);
                means = guess_of(&plain).ok();
            }
            if guess || means.is_some() {
                out.push((name, means));
            }
        }
    };
    TAGGED.captures_iter(html).for_each(|c| add(c, true));
    for script in SCRIPT.captures_iter(html) {
        QUOTED.captures_iter(script.get(1).map_or("", |m| m.as_str())).for_each(|c| add(c, false));
    }
    Asked { sex: WOMAN.is_match(html) as usize, names: out }
}

/// A picture kept here, as a page carries it.
fn still(config: &Config, door: &str) -> Option<String> {
    Some(format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(kept(config, door)?)))
}

/// A tag that asks for an exercise, or what is no tag of the page (a script, a style, a comment).
static PLACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<script\b.*?</script\s*>|<style\b.*?</style\s*>|<!--.*?-->|<[a-z][a-z0-9-]*\b[^<>]*?\sdata-exo\s*=\s*(?:"([^"<>]{1,80})"|'([^'<>]{1,80})')[^<>]*>"#)
        .expect("valid regex")
});

/// The page (locked: pages.rs) with each picture in its tag's own HTML: seen where no script runs yet (Android's
/// conversation before the first touch, a card's picture). And the doors of the pictures put in.
pub fn show(config: &Config, locked: &str, asked: &Asked) -> (String, HashSet<String>) {
    let (mut shown, mut room) = (HashSet::new(), STILLS);
    if asked.names.iter().all(|(_, exercise)| exercise.is_none()) {
        return (locked.to_string(), shown); // most pages: nothing to look for
    }
    let html = PLACE.replace_all(locked, |c: &regex::Captures| {
        let tag = c[0].to_string();
        let Some(name) = c.get(1).or(c.get(2)).map(|m| tk::squeeze(m.as_str()).to_lowercase()) else { return tag };
        let Some(e) = asked.names.iter().find(|(n, _)| *n == name).and_then(|(_, i)| CATALOGUE.exercises.get((*i)?)) else { return tag };
        let door = &e.doors[2 + asked.sex];
        let Some(still) = (room > 0).then(|| still(config, door)).flatten() else { return tag };
        room -= 1;
        shown.insert(door.clone());
        format!("{tag}<span class=\"bip-exo\"><img alt=\"{}\" src=\"{still}\"></span>", e.name)
    });
    (html.into_owned(), shown)
}

/// What the page carries before its kit (pagekit/exo.js reads it): its exercises' doors, and the pictures here that its
/// HTML has not (`shown`). "" for a page without exercises.
pub fn seed(config: &Config, asked: &Asked, shown: &HashSet<String>) -> String {
    let (sex, mut all, mut pictures) = (asked.sex, Map::new(), HashMap::new());
    for (name, means) in &asked.names {
        let Some(i) = means else { continue };
        let e = &CATALOGUE.exercises[*i];
        if pictures.len() + shown.len() < STILLS && !shown.contains(&e.doors[2 + sex]) {
            pictures.entry(e.doors[2 + sex].clone()).or_insert_with_key(|door| still(config, door));
        }
        all.insert(name.clone(), json!([e.name, e.doors[0], e.doors[1], e.doors[2], e.doors[3]]));
    }
    if all.is_empty() {
        return String::new();
    }
    pictures.retain(|_, picture| picture.is_some());
    format!("<script type=\"application/json\" id=\"{SEED_ID}\">{}</script>", json!({"sex": sex, "all": all, "pictures": pictures}))
}

pub const SEED_ID: &str = "bip-exo-seed";

/// pagekit/exo.css and exo.js, for a page that has exercises.
pub fn kit_css() -> &'static str {
    crate::assets::text(&crate::assets::STATIC, "pagekit/exo.css").unwrap_or("")
}

pub fn kit_js() -> String {
    let source = crate::assets::text(&crate::assets::STATIC, "pagekit/exo.js").unwrap_or("");
    source.replace("__BIP_EXO_PLAYER__", &PLAYER.0)
}

/// The player: its door, and itself gzipped (the bridge's own copy: nothing that runs comes from the release).
static PLAYER: LazyLock<(String, Vec<u8>)> = LazyLock::new(|| {
    let source = crate::assets::file(&crate::assets::STATIC, "vendor/exo-player.js").unwrap_or(b"");
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let _ = std::io::Write::write_all(&mut gz, source);
    (door(&hex::encode(sha2::Sha256::digest(source))), gz.finish().unwrap_or_default())
});

fn folder(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("exercises")
}

/// A file of the catalogue kept here (used now: the last to go).
fn kept(config: &Config, door: &str) -> Option<Vec<u8>> {
    let path = folder(config).join(CATALOGUE.files.get(door)?.sha);
    let data = std::fs::read(&path).ok()?;
    let _ = std::fs::File::options().append(true).open(&path).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    Some(data)
}

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(crate::weather::user_agent())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
});

/// The file at a page's door: from here, else its own bytes of the release, kept only when they are the catalogue's.
/// None: no such file, or it can't be had now.
pub async fn file(config: &Config, door: &str) -> Option<Vec<u8>> {
    if door == "0/0" {
        return Some(b"1".to_vec()); // exo.js: is there a place behind this page?
    }
    if door == PLAYER.0 {
        return Some(PLAYER.1.clone());
    }
    if let Some(data) = kept(config, door) {
        return Some(data);
    }
    let file = CATALOGUE.files.get(door)?;
    let url = format!("{}/{}/exercises.bin", config.maps.exercises_url, CATALOGUE.release);
    let range = format!("bytes={}-{}", file.at, file.at + file.len - 1);
    let answer = HTTP.get(url).header("range", range).send().await.ok().filter(|r| {
        r.status() == 206 && r.content_length() == Some(file.len as u64) // never more than asked, whoever answers
    })?;
    let data = answer.bytes().await.ok()?;
    if hex::encode(sha2::Sha256::digest(&data))[..32] != *file.sha {
        tracing::warn!(file = file.sha, "exercise file refused: not the catalogue's");
        return None;
    }
    let root = folder(config);
    let path = root.join(file.sha);
    let temporary = path.with_extension(format!("part{}", rand::random::<u32>()));
    if std::fs::create_dir_all(&root).is_ok() && tk::replace_with(&temporary, &path, &data).is_ok() {
        crate::map_tiles::prune(&root, CACHE_BYTES);
    }
    Some(data.to_vec())
}

/// Before a page is saved: its exercises' pictures fetched, all at once. What to tell the agent: the names not found
/// with the closest ones, and what a name close to an exercise's was taken for.
pub async fn prepare(config: &Config, asked: &Asked) -> String {
    let (sex, mut doors, mut taken, mut missing) = (asked.sex, Vec::new(), Vec::new(), Vec::new());
    for (name, means) in &asked.names {
        match means {
            Some(i) => {
                let e = &CATALOGUE.exercises[*i];
                if e.words != words(name) {
                    taken.push(format!("« {name} » = {}", e.name));
                }
                if doors.len() < STILLS && !doors.contains(&e.doors[2 + sex]) {
                    doors.push(e.doors[2 + sex].clone());
                }
            }
            None => missing.push(name),
        }
    }
    let _ = tokio::time::timeout(STILLS_WAIT, futures::future::join_all(doors.iter().map(|d| file(config, d)))).await;
    let taken = if taken.is_empty() { String::new() } else { format!("\nExercises shown: {}.", taken.join(", ")) };
    taken + &unknown(missing.into_iter().map(String::as_str))
}

/// What to tell the agent about names there is no exercise for ("": none).
pub fn unknown<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut said: Vec<String> = names
        .map(|n| {
            // (a name in a script's data is not guessed: its exercise is the closest one then)
            let closest = find(n).map_or_else(|closest| closest.join(", "), |i| CATALOGUE.exercises[i].name.into());
            format!("« {} » (closest: {})", tk::head(n, 60), if closest.is_empty() { "none" } else { &closest })
        })
        .collect();
    said.dedup();
    if said.is_empty() {
        return String::new();
    }
    format!(
        "\nNo such exercise, nothing shown there: {}. Names are in English. If one of these is the same movement, write its \
name in data-exo and update the page; else take the tag out.",
        said.join("; ")
    )
}

static BY_HAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<svg\b|<pre\b[^>]*>(.*?)</pre\s*>").expect("valid regex"));

/// What to tell the agent about a page it drew itself, SVG or characters, without one of the real movements ("": none): an
/// earlier page with drawings made it draw again, whatever create_page's description says (Alex 29/12). Its words may be
/// in any language, the names here are English: the agent knows what its drawings show.
pub fn by_hand(html: &str) -> String {
    if html.contains("data-exo") {
        return String::new();
    }
    // (a <pre> of « A -> B » lines only is a diagram the kit draws)
    let arrow = |line: &str| line.contains("->") || line.contains("-&gt;");
    let drawing = |text: &str| text.lines().any(|line| !line.trim().is_empty() && !arrow(line));
    let drawn = BY_HAND.captures_iter(html).filter(|c| c.get(1).is_none_or(|text| drawing(text.as_str()))).count();
    if drawn == 0 {
        return String::new();
    }
    format!(
        "\nYou drew {drawn} picture(s) by hand in this page. If they show gym exercises, the kit has the real movements, {} of \
them in 3D: put <div data-exo=\"english name\"></div> in place of each drawing and update the page. Else leave it as it is.",
        CATALOGUE.exercises.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Names made plain, names guessed.
        pub static WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    }

    /// Review 28/12: every quoted text of a script was compared with the 682 names made plain again (5 000 texts: 37 s).
    #[test]
    fn a_script_s_texts_cost_one_look_and_few_guesses() {
        LazyLock::force(&CATALOGUE);
        let texts: String = (0..5000).map(|i| format!("{{n:\"Lait {i} on the band with dumbbells\",exo:'push-ups'}},")).collect();
        let html = format!(
            "<div data-exo=\"incline dumbbell press\"></div><div data-exo=\"yoga\"></div><script>const S=[{texts}{{exo:\"incline \
             dumbbell press machine\"}}];S.map(e=>`<div data-exo=\"${{e.exo}}\"></div>`)</script>"
        );
        WORK.set((0, 0));
        let asked = asked(&html);
        let (plains, guesses) = WORK.get();
        assert_eq!(guesses, 3, "what a tag names, and what is made of the catalogue's words only");
        assert!(plains <= 5_010, "one look at each different text: {plains}");
        let names: Vec<_> = asked.names.iter().map(|(n, i)| (n.as_str(), i.map(|i| CATALOGUE.exercises[i].name))).collect();
        assert_eq!(names, [("incline dumbbell press", Some("Dumbbell Incline Bench Press")), ("yoga", None), ("push-ups", Some("Push Up"))]);
        // tags are guessed, so they are counted
        let many: String = (0..5000).map(|i| format!("<div data-exo=\"yoga {i}\"></div>")).collect();
        WORK.set((0, 0));
        assert_eq!(super::asked(&many).names.len(), NAMES);
        assert_eq!(WORK.get().1, NAMES);
        let known: String = (0..5000).map(|i| format!("'{} {}',", CATALOGUE.exercises[i % 682].name, CATALOGUE.exercises[i / 9].name)).collect();
        WORK.set((0, 0));
        super::asked(&format!("<script>const S=[{known}];draw('<div data-exo=\"'+x+'\">')</script>"));
        assert!(WORK.get().1 <= NAMES && WORK.get().0 <= 5_010, "{:?}", WORK.get());
        // a script's data says an exercise as a tag does
        let data = "<script>const S=['goblet squat','preacher curl','upright row','shrugs','hip abduction','standing calf raise'];\
                    draw(`<div data-exo=\"${x}\">`)</script>";
        assert_eq!(super::asked(data).names.len(), 6);
        // a script's name close to an exercise's: said when the page's check finds it empty
        assert!(unknown(["dumbbell incline press"].into_iter()).contains("(closest: Dumbbell Incline Bench Press)"));
    }

    #[test]
    fn a_picture_is_in_its_tag_s_html_before_any_script_and_only_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let html = "<!-- <div data-exo=\"front plank\"> --><p class=x data-exo='Front  Plank'></p><div data-exo=\"yoga\"></div>\
                    <script type=\"application/json\">[\"push-ups\"]</script><script>draw(`<div data-exo=\"${x}\"></div>`)</script>";
        let asked = asked(html);
        assert_eq!(asked.names.iter().filter(|(_, i)| i.is_some()).count(), 2, "its data may be in another script");
        assert_eq!(show(&config, html, &asked), (html.to_string(), HashSet::new()), "no picture here yet: as it was");
        let still_of = |name: &str| CATALOGUE.exercises[find(name).unwrap()].doors[2].clone();
        std::fs::create_dir_all(folder(&config)).unwrap();
        for name in ["front plank", "push up"] {
            std::fs::write(folder(&config).join(CATALOGUE.files[&still_of(name)].sha), name).unwrap();
        }
        let (page, shown) = show(&config, html, &asked);
        assert!(page.contains("<p class=x data-exo='Front  Plank'><span class=\"bip-exo\"><img alt=\"Front Plank on Elbows\" src=\"data:image/webp;base64,"));
        assert_eq!((page.matches("<img").count(), shown.len()), (1, 1));
        let seed = seed(&config, &asked, &shown);
        assert_eq!(seed.matches("data:image/webp").count(), 1, "the one a script draws, not the one in the page");
        assert!(seed.contains(&format!("\"{}\":\"data:", still_of("push up"))));
    }

    fn named(name: &str) -> &'static str {
        find(name).map_or("", |i| CATALOGUE.exercises[i].name)
    }

    #[test]
    fn a_page_drawn_by_hand_is_told_of_the_real_movements() {
        let said = by_hand("<h2>Planche</h2><svg><circle/></svg><h2>Chaise</h2><pre class=\"diagram\"> (o)\n /|\\ -> up</pre>");
        assert!(said.contains("2 picture(s)") && said.contains("682 of them") && said.contains("data-exo"), "{said}");
        for quiet in ["<h1>Budget</h1><table></table>", "<pre class=\"diagram\">A -> B\nB -&gt; C</pre>",
                      "<svg></svg><div data-exo=\"front plank\"></div>", "<script>Bip.bars(\"#c\",{})</script>"] {
            assert_eq!(by_hand(quiet), "", "{quiet}");
        }
    }

    #[test]
    fn a_name_as_an_agent_writes_it_finds_its_exercise() {
        for (asked, name) in [
            ("front plank", "Front Plank on Elbows"), ("Plank", "Front Plank on Elbows"), ("side plank", "Elbow Side Plank"),
            ("push-ups", "Push Up"), ("pushup", "Push Up"), ("press ups", "Push Up"), ("squats", "Bodyweight Squat"),
            ("goblet squat", "Dumbbell Goblet Squat"), ("DB bench press", "Dumbbell Bench Press"), ("bench press", "Barbell Bench Press"),
            ("RDL", "Barbell Romanian Deadlift"), ("dumbbell RDL", "Deficit Dumbbell Romanian Deadlift"), ("lat pulldown", "Lat Pulldown"),
            ("pulldown lat", "Lat Pulldown"), ("biceps curls", "Dumbbell Curl"), ("hammer curls", "Dumbbell Hammer Curl"),
            ("Lateral raises", "Dumbbell Lateral Raise"), ("glute bridges", "Glute Bridge"), ("hip thrust", "Barbell Hip Thrust"),
            ("crunch", "Crunches"), ("bicycle crunch", "Bicycle Crunches"), ("mountain climbers", "Mountain Climber"),
            ("jumping jacks", "Jumping Jack"), ("burpees", "Burpee"), ("bird-dog", "Bird Dog"), ("dead bugs", "Dead Bug"),
            ("superman", "Supermans"), ("band row", "Band Row"), ("standing band row", "Band Row"), ("resistance band row", "Band Row"), ("wall sit", "Wall Sit"),
            ("walking lunges", "Walking Lunge"), ("bulgarian split squats", "Bulgarian Split Squat"), ("pull-ups", "Pull Ups"),
            ("chin up", "Chin Ups"), ("dips", "Parallel Bar Dips"), ("triceps dips", "Bench Dips"), ("face pulls", "Cable Rope Face Pulls"),
            ("leg press", "Machine Leg Press"), ("calf raises", "Standing Calf Raise (Machine)"), ("farmer's walk", "Dumbbell Farmer Carry"),
            ("kettlebell swings", "Kettlebell Swing"), ("arnold press", "Arnold Press"), ("incline dumbbell press", "Dumbbell Incline Bench Press"),
            ("one-arm dumbbell row", "Dumbbell Single Arm Row"), ("cat-cow", "Cat Camel"), ("fire hydrant", "Fire Hydrants"),
            ("trx row", "Suspension Row"), ("russian twist", "Bodyweight Russian Twist"), ("yoga", ""), ("band pull apart", ""), ("wall push up", ""), ("squat jumps", "Jump Squats"),
        ] {
            assert_eq!(named(asked), name, "{asked}: {:?}", find(asked).err());
        }
    }

    #[test]
    fn every_usual_name_and_every_exercise_is_found_by_its_own_name() {
        for (bare, usual) in USUAL {
            assert_eq!(plain(bare), bare, "never matched");
            assert_eq!(named(bare), usual);
        }
        for e in &CATALOGUE.exercises {
            assert!(USUAL.iter().any(|(bare, _)| *bare == plain(e.name)) || plain(named(e.name)) == plain(e.name), "{}: {}", e.name, named(e.name));
        }
    }
}
