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
    /// In how many exercises a word is.
    known: HashMap<String, usize>,
}

static CATALOGUE: LazyLock<Catalogue> = LazyLock::new(|| {
    let mut lines = include_str!("../assets/exercises.txt").lines().skip(1);
    let release = lines.next().unwrap_or_default();
    let (mut exercises, mut files, mut known, mut at) = (Vec::new(), HashMap::new(), HashMap::new(), 0);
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
    Catalogue { release, exercises, files, known }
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
const USUAL: [(&str, &str); 61] = [
    ("squat", "Bodyweight Squat"), ("back squat", "Barbell Squat"), ("lunge", "Forward Lunge"),
    ("reverse lunge", "Bodyweight Reverse Lunge"), ("side lunge", "Bodyweight Alternating Lateral Lunge"),
    ("lateral lunge", "Bodyweight Alternating Lateral Lunge"), ("step up", "Bodyweight Step-Up"),
    ("plank", "Front Plank on Elbows"), ("front plank", "Front Plank on Elbows"), ("forearm plank", "Front Plank on Elbows"), ("elbow plank", "Front Plank on Elbows"),
    ("high plank", "Hand Plank"), ("side plank", "Elbow Side Plank"), ("knee push up", "Bodyweight Knee Push Ups"),
    ("bench press", "Barbell Bench Press"), ("incline bench press", "Barbell Incline Bench Press"),
    ("deadlift", "Barbell Deadlift"), ("romanian deadlift", "Barbell Romanian Deadlift"),
    ("bent over row", "Barbell Bent Over Row"), ("row", "Barbell Bent Over Row"), ("dumbbell row", "Dumbbell Row Unilateral"),
    ("dumbbell bent over row", "Dumbbell Row Bilateral"), ("seated row", "Machine Seated Cable Row"),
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
        text = text.replace(&format!(" {other} "), &format!(" {ours} "));
    }
    text.trim().to_string()
}

fn words(name: &str) -> HashSet<String> {
    plain(name)
        .split(' ')
        .filter(|w| !matches!(*w, "" | "the" | "a" | "on" | "with" | "and" | "to" | "of" | "exercise" | "hold"))
        .map(str::to_string)
        .collect()
}

/// The exercise a name means (its place in the catalogue), else the three closest names. Rare words count more; a
/// name with a word the exercise has not (but « standing ») is never guessed.
fn find(name: &str) -> Result<usize, Vec<&'static str>> {
    let c = &*CATALOGUE;
    let asked = plain(name);
    let usual = USUAL.iter().find(|(bare, _)| *bare == asked).map(|(_, usual)| *usual);
    if let Some(i) = c.exercises.iter().position(|e| usual.map_or_else(|| plain(e.name) == asked, |u| e.name == u)) {
        return Ok(i);
    }
    let asked = words(name);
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

/// A page's exercises: those its tags name, and those a script of it that draws such tags may name (a quoted name of
/// the catalogue in its data). `(as written, what it means)`, each name once.
fn asked(html: &str) -> Vec<(String, Result<usize, Vec<&'static str>>)> {
    if !html.contains("data-exo") {
        return Vec::new();
    }
    let mut out: Vec<(String, Result<usize, Vec<&'static str>>)> = Vec::new();
    let mut add = |found: regex::Captures, guess: bool| {
        let name = tk::squeeze(found.get(1).or(found.get(2)).map_or("", |m| m.as_str())).to_lowercase();
        // a name a script puts together (`${e.exo}`, `' + e.exo + '`) is in its data
        if !name.contains(['$', '+', '{']) && !out.iter().any(|(n, _)| *n == name) {
            let means = find(&name);
            if !guess || means.is_ok() {
                out.push((name, means));
            }
        }
    };
    TAGGED.captures_iter(html).for_each(|c| add(c, false));
    for script in SCRIPT.captures_iter(html).filter(|s| s[1].contains("data-exo") || s[1].contains("dataset.exo")) {
        QUOTED.captures_iter(script.get(1).map_or("", |m| m.as_str())).for_each(|c| add(c, true));
    }
    out
}

fn sex(html: &str) -> usize {
    WOMAN.is_match(html) as usize
}

/// What the page carries before its kit (pagekit/exo.js reads it): its exercises' doors, and their pictures when they
/// are here. "" for a page without exercises.
pub fn seed(config: &Config, html: &str) -> String {
    let (sex, mut all, mut pictures) = (sex(html), Map::new(), HashMap::new());
    for (name, means) in asked(html) {
        let Ok(i) = means else { continue };
        let e = &CATALOGUE.exercises[i];
        if pictures.len() < STILLS {
            pictures.entry(e.doors[2 + sex].clone()).or_insert_with_key(|door| {
                let still = kept(config, door)?;
                Some(format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(still)))
            });
        }
        all.insert(name, json!([e.name, e.doors[0], e.doors[1], e.doors[2], e.doors[3]]));
    }
    if all.is_empty() {
        return String::new();
    }
    pictures.retain(|_, picture| picture.is_some());
    format!("<script type=\"application/json\" id=\"{SEED_ID}\">{}</script>", json!({"sex": sex, "all": all, "pictures": pictures}))
}

pub const SEED_ID: &str = "bip-exo-seed";

/// pagekit/exo.js, for a page that has exercises.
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
    let answer = HTTP.get(url).header("range", range).send().await.ok().filter(|r| r.status() == 206)?;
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
pub async fn prepare(config: &Config, html: &str) -> String {
    let (sex, mut doors, mut taken, mut missing) = (sex(html), Vec::new(), Vec::new(), Vec::new());
    for (name, means) in asked(html) {
        match means {
            Ok(i) => {
                let e = &CATALOGUE.exercises[i];
                if e.words != words(&name) {
                    taken.push(format!("« {name} » = {}", e.name));
                }
                if doors.len() < STILLS && !doors.contains(&e.doors[2 + sex]) {
                    doors.push(e.doors[2 + sex].clone());
                }
            }
            Err(_) => missing.push(name),
        }
    }
    let _ = tokio::time::timeout(STILLS_WAIT, futures::future::join_all(doors.iter().map(|d| file(config, d)))).await;
    let taken = if taken.is_empty() { String::new() } else { format!("\nExercises shown: {}.", taken.join(", ")) };
    taken + &unknown(missing.iter().map(String::as_str))
}

/// What to tell the agent about names there is no exercise for ("": none).
pub fn unknown<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut said: Vec<String> = names
        .filter_map(|n| {
            let closest = find(n).err()?.join(", ");
            Some(format!("« {} » (closest: {})", tk::head(n, 60), if closest.is_empty() { "none" } else { &closest }))
        })
        .collect();
    said.dedup();
    if said.is_empty() {
        return String::new();
    }
    format!(
        "\nNo such exercise, nothing shown there: {}. If one of these is the same movement, write its name in data-exo \
and update the page; else take the tag out.",
        said.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> &'static str {
        find(name).map_or("", |i| CATALOGUE.exercises[i].name)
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
