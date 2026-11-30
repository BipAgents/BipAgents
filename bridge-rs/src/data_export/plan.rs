//! What an archive takes, decided once at `POST /v1/export` (the plan): the files of the person's folders, each with
//! its name in the archive and the part it goes in. Only folders of the place's home are walked, each through folder
//! descriptors (beneath.rs): a link an agent or a sandbox put anywhere is never followed (counted, named in the
//! manifest), a hidden or secret-looking file is never taken (sent_files.rs `secret_looking`: `.env`, `auth.json`,
//! keys, tokens, `config.*`, anything under a dot-folder, a `vault` or `secrets` folder).
//!
//! The folders, per agent (storage_watch.rs measures the same ones):
//!
//!     Agents/<agent>/<memory>/         SOUL.md, memories/MEMORY.md, memories/USER.md, knowledge/… (its profile)
//!     Agents/<agent>/<files>/<kind>/   received (uploads), made for you (its sent files' copies), audio, pages (by
//!                                      title), maps, to send (/envoi), shared (/partage), workspace (its sandboxes'
//!                                      /workspace), set aside (space-archives, space-out)
//!     <notebook>/                      the Carnet (notebook/carnet), its health part, its papers
//!
//! Never walked: the bridge's own data as a whole (keys, tokens, the vault, mailboxes, connectors, backups), Hermes'
//! settings (`.env`, `config.yaml`, `auth.json`), the browsers' profiles (their sessions), the archives' indexes.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::words::Words;
use crate::beneath::{Dir, Kind, Stat};
use crate::config::{AgentConfig, Config};

/// The archive's one folder at its root.
pub const TOP: &str = "BipAgents";

/// The archive's limits (the route's: `Limits::default()`).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// A part holds about this much of the place's files (its first one also the conversations).
    pub part_bytes: u64,
    /// A file larger than this is left out (said in the manifest): with the parts' own limits (their size, at most
    /// [`PART_ENTRIES`] entries) a part stays a plain zip (no ZIP64), which every phone and computer opens.
    pub max_file: u64,
    /// Files taken at most; the rest is counted.
    pub max_files: usize,
}

/// Entries of a part at most: a zip of more than 65 535 is a ZIP64 (the zip crate makes one on its own).
pub const PART_ENTRIES: usize = 60_000;
/// Names looked at, at most, when planning (files, folders, links, whatever they are): the walk stops there (said in
/// the manifest and the README), so a workspace of millions of small files never holds the plan for minutes.
pub const MAX_SEEN: usize = 500_000;

impl Default for Limits {
    fn default() -> Self {
        Limits { part_bytes: 1 << 30, max_file: 4_000_000_000, max_files: 100_000 }
    }
}

/// A file the archive takes: `relative` under `roots[root]`, `name` its path in the archive (under `TOP`); or a photo
/// of a message (`photo`: read from the conversation when its part is sent, `root` and `relative` unused).
#[derive(Debug, Clone)]
pub struct Planned {
    pub root: usize,
    pub relative: PathBuf,
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    /// What it should weigh in its part, about: its size, or what it takes on the disk when less (a sparse file's
    /// zeros all but vanish once zipped).
    pub cost: u64,
    pub photo: Option<PhotoRef>,
}

/// A photo of a message: the `n`-th attachment of row `row` of Hermes' session `segment` (what the attachment route
/// reads, threads/mod.rs `photo_of`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PhotoRef {
    pub agent: String,
    pub segment: String,
    pub row: i64,
    pub n: usize,
    pub mime: String,
}

/// What was left out when planning.
#[derive(Debug, Clone, Default)]
pub struct LeftOut {
    pub links: u64,
    /// Where the links were (archive names, the first 50).
    pub link_names: Vec<String>,
    pub too_big: Vec<String>,
    pub over_limit: u64,
    pub outside: Vec<String>,
    pub secret_looking: u64,
    /// The walk stopped after [`MAX_SEEN`] names: what came after was not looked at.
    pub walk_stopped: bool,
}

/// An agent of the archive.
#[derive(Debug, Clone)]
pub struct AgentFolder {
    pub agent: String,
    pub name: String,
    /// `Agents/<name>` (under `TOP`).
    pub folder: String,
    /// Its Hermes profile, when this bridge manages it.
    pub profile: Option<PathBuf>,
    /// Other people write to it (the family's agent, a project agent, one a relative's agents message): what it keeps
    /// mixes their words with the person's, so only her own sent files and her own turns go in the archive (Alex 30/11:
    /// « jamais ce que ses proches ont écrit »).
    pub others_write: bool,
}

#[derive(Debug, Clone)]
pub struct Part {
    pub files: std::ops::Range<usize>,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct Plan {
    /// The place's home (its real path): every root is below it.
    pub home: PathBuf,
    /// The folders walked, each by its path below `home` (opened from it through descriptors, never through a link).
    pub roots: Vec<PathBuf>,
    pub files: Vec<Planned>,
    pub parts: Vec<Part>,
    pub agents: Vec<AgentFolder>,
    pub left_out: LeftOut,
    /// What the first part's conversations should take, about (their stores' size).
    pub essentials: u64,
    /// A file's real path → its index in `files` (a message's attachment links to it).
    pub by_host: HashMap<PathBuf, usize>,
    /// A message's photo (agent, segment, row, n) → its index in `files`.
    pub photos: HashMap<(String, String, i64, usize), usize>,
    /// The first part's own entries, about (its README, settings, each conversation's two files).
    pub first_entries: usize,
    pub limits: Limits,
}

impl Plan {
    pub fn bytes(&self) -> u64 {
        self.parts.iter().map(|p| p.bytes).sum()
    }

    /// The part (0-based) a planned file goes in.
    pub fn part_of(&self, index: usize) -> usize {
        self.parts.iter().position(|p| p.files.contains(&index)).unwrap_or(0)
    }

    /// The archive name of the file at `host` (a real path), when the archive takes it.
    pub fn name_of_host(&self, host: &Path) -> Option<&str> {
        self.by_host.get(host).map(|i| self.files[*i].name.as_str())
    }

    /// The photo of a message, when the plan takes it: its index in `files`.
    pub fn photo(&self, agent: &str, segment: &str, row: i64, n: usize) -> Option<usize> {
        self.photos.get(&(agent.to_string(), segment.to_string(), row, n)).copied()
    }

    /// The conversations' photos, after the files, each with its name and size, then the parts made again: the first
    /// part keeps the conversations' text only (`essentials`: what they take besides their photos, about;
    /// `conversations`: how many), the photos go in parts like any file.
    pub fn add_photos(&mut self, photos: Vec<(PhotoRef, String, u64, i64)>, essentials: u64, conversations: usize) {
        for (photo, name, size, mtime) in photos {
            if self.files.len() >= self.limits.max_files {
                self.left_out.over_limit += 1;
                continue;
            }
            let key = (photo.agent.clone(), photo.segment.clone(), photo.row, photo.n);
            self.photos.insert(key, self.files.len());
            self.files.push(Planned {
                root: usize::MAX,
                relative: PathBuf::new(),
                name,
                size,
                mtime,
                cost: size,
                photo: Some(photo),
            });
        }
        self.essentials = essentials;
        self.first_entries = 4 + 2 * self.agents.len() + 2 * conversations;
        self.parts = split(&self.files, self.essentials, self.first_entries, self.limits.part_bytes, PART_ENTRIES);
    }

    /// Root `root` opened again (at streaming): from the home, one name at a time, never through a link.
    pub fn open_root(&self, root: usize) -> std::io::Result<Dir> {
        open_below(&self.home, &self.roots[root])
    }
}

/// `relative` (plain names, not empty) under `home`, opened through descriptors: a link anywhere on the way is refused.
pub fn open_below(home: &Path, relative: &Path) -> std::io::Result<Dir> {
    if relative.as_os_str().is_empty() {
        // never the whole home
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the home itself"));
    }
    Dir::open(home)?.sub(relative)
}

/// Where `path` is below `home`, by its names (no `..`): None when it isn't. `home_real`: the home's real path, for a
/// path the configuration wrote through a link above the home.
pub fn below(path: &Path, home: &Path, home_real: &Path) -> Option<PathBuf> {
    let lexical = |base: &Path| -> Option<PathBuf> {
        let rest = path.strip_prefix(base).ok()?;
        let mut out = PathBuf::new();
        for part in rest.components() {
            match part {
                std::path::Component::Normal(name) => out.push(name),
                std::path::Component::CurDir => {}
                _ => return None,
            }
        }
        (!out.as_os_str().is_empty()).then_some(out)
    };
    if !path.is_absolute() {
        return None;
    }
    lexical(home).or_else(|| lexical(home_real)).or_else(|| {
        // the configuration's path through a link of the system (macOS /var → /private/var): its real parent
        let parent = std::fs::canonicalize(path.parent()?).ok()?;
        let joined = parent.join(path.file_name()?);
        let rest = joined.strip_prefix(home_real).ok()?;
        (!rest.as_os_str().is_empty()).then(|| rest.to_path_buf())
    })
}

// -- names ----------------------------------------------------------------------------------------------------------

/// One name of a path, safe on every system the archive is opened on: no separator, no character Windows refuses,
/// no control character, not empty, at most 100 characters (its extension kept).
pub fn clean(name: &str) -> String {
    let mapped: String =
        name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let trimmed = mapped.trim().trim_end_matches(['.', ' ']).to_string();
    let out = if trimmed.is_empty() || trimmed == "." || trimmed == ".." { "_".to_string() } else { trimmed };
    if out.chars().count() <= 100 {
        return out;
    }
    let (stem, ext) = split_ext(&out);
    let ext = if ext.chars().count() <= 10 { ext } else { "" };
    let keep = 100 - ext.chars().count();
    format!("{}{ext}", stem.chars().take(keep).collect::<String>().trim_end())
}

/// (stem, `.ext`) of a file name (a leading dot is no extension).
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// The names given in the archive, so none is given twice (case aside: macOS and Windows would merge them).
#[derive(Debug, Default)]
pub struct Names {
    taken: HashSet<String>,
}

impl Names {
    /// `wanted`, or « wanted (2) », « wanted (3) »… before its extension.
    pub fn unique(&mut self, wanted: &str) -> String {
        if self.taken.insert(wanted.to_lowercase()) {
            return wanted.to_string();
        }
        let (folder, file) = match wanted.rfind('/') {
            Some(i) => (&wanted[..=i], &wanted[i + 1..]),
            None => ("", wanted),
        };
        let (stem, ext) = split_ext(file);
        for n in 2.. {
            let candidate = format!("{folder}{stem} ({n}){ext}");
            if self.taken.insert(candidate.to_lowercase()) {
                return candidate;
            }
        }
        unreachable!("an unbounded range")
    }
}

/// `12 hex-` an upload's stored name starts with (files.rs): not the person's name for it.
static STORED_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{12}-(.)").expect("valid regex"));

fn without_stored_id(name: &str) -> &str {
    match STORED_ID.captures(name).and_then(|c| c.get(1)) {
        Some(rest) => &name[rest.start()..],
        None => name,
    }
}

// -- the folders ----------------------------------------------------------------------------------------------------

/// How a folder's files are named in the archive.
#[derive(Debug, Clone)]
enum How {
    /// Its tree as it is (`strip_ids`: an upload's stored id taken off its name).
    Tree { strip_ids: bool },
    /// Every file at the folder's level (the sent files' copies: `<16 hex>/<name>`).
    Flat,
    /// These files only: (relative path, name in the archive under the prefix).
    Only(Vec<(PathBuf, String)>),
    /// Hermes' persistent sandboxes (`sandboxes/docker/<task>/workspace`, sent_files.rs): each task's workspace as a
    /// tree under `<prefix>/<task>`.
    Workspaces,
}

#[derive(Debug, Clone)]
struct Source {
    dir: PathBuf,
    /// Where it goes in the archive (under `TOP`).
    prefix: String,
    how: How,
    /// What it is, for the manifest when it is outside the home.
    label: String,
}

/// Folders named once: the agents' uploads may be one folder for several agents (it goes with the first).
fn sources(config: &Config, agents: &[AgentFolder], w: &Words) -> Vec<Source> {
    let data = PathBuf::from(config.data_dir());
    let mut out = Vec::new();
    // what the agents are: their personality and memory first, with the Carnet (the first part)
    for a in agents {
        let Some(profile) = a.profile.as_ref().filter(|_| !a.others_write) else { continue };
        let memory = format!("{}/{}", a.folder, clean(w.memory));
        let only = ["SOUL.md", "memories/MEMORY.md", "memories/USER.md"]
            .iter()
            .map(|r| (PathBuf::from(r), r.rsplit('/').next().unwrap_or(r).to_string()))
            .collect();
        out.push(Source {
            dir: profile.clone(),
            prefix: memory.clone(),
            how: How::Only(only),
            label: format!("{}: memory", a.agent),
        });
        out.push(Source {
            dir: profile.join("knowledge"),
            prefix: format!("{memory}/{}", clean(w.memory_pages)),
            how: How::Tree { strip_ids: false },
            label: format!("{}: memory pages", a.agent),
        });
    }
    let notebook = crate::notebook::root(config);
    let nb = clean(w.notebook);
    let words = crate::notebook::words(w.lang);
    out.push(Source {
        dir: notebook.join("carnet"),
        prefix: nb.clone(),
        how: How::Tree { strip_ids: false },
        label: "notebook".into(),
    });
    out.push(Source {
        dir: notebook.join("private"),
        prefix: format!("{nb}/{}", clean(words.private)),
        how: How::Tree { strip_ids: false },
        label: "notebook: health".into(),
    });
    out.push(Source {
        dir: notebook.join("papers"),
        prefix: format!("{nb}/{}", clean(w.papers)),
        how: How::Tree { strip_ids: false },
        label: "notebook: papers".into(),
    });
    // then what they made and keep
    let mut uploads: Vec<PathBuf> = Vec::new();
    for a in agents {
        let Some(agent) = config.agent(Some(&a.agent)) else { continue };
        let files = format!("{}/{}", a.folder, clean(w.files));
        let kind = |k: &str| format!("{files}/{}", clean(k));
        let label = |k: &str| format!("{}: {k}", a.agent);
        if let Some(root) = agent.upload_dir_host.as_deref().filter(|r| !r.is_empty()).map(PathBuf::from) {
            if !uploads.contains(&root) {
                uploads.push(root.clone());
                out.push(Source {
                    dir: root,
                    prefix: kind(w.received),
                    how: How::Tree { strip_ids: true },
                    label: label("received"),
                });
            }
        }
        if a.others_write {
            continue; // its made files, pages, workspace…: from everyone's turns
        }
        let name = agent.name.as_str();
        out.push(Source {
            dir: crate::sent_files::root(config).join(name),
            prefix: kind(w.made),
            how: How::Flat,
            label: label("made"),
        });
        out.push(Source {
            dir: crate::agent_tools::audio_root(config).join(name),
            prefix: kind(w.audio),
            how: How::Tree { strip_ids: false },
            label: label("audio"),
        });
        let mut pages = Vec::new();
        let mut titles = Names::default();
        for page in crate::pages::list_pages(config, name) {
            let id = crate::tools_knowledge::str_or_empty(page.get("page"));
            if id.is_empty() {
                continue;
            }
            let title = crate::tools_knowledge::str_or_empty(page.get("title"));
            let shown = clean(if title.trim().is_empty() { &id } else { title.trim() });
            pages.push((PathBuf::from(format!("{id}.html")), titles.unique(&format!("{shown}.html"))));
        }
        out.push(Source {
            dir: crate::pages::root(config).join(name),
            prefix: kind(w.pages),
            how: How::Only(pages),
            label: label("pages"),
        });
        out.push(Source {
            dir: crate::maps::media_root(config).join(name),
            prefix: kind(w.maps),
            how: How::Tree { strip_ids: false },
            label: label("maps"),
        });
        out.push(Source {
            dir: data.join("envoi").join(name),
            prefix: kind(w.outbox),
            how: How::Tree { strip_ids: false },
            label: label("outbox"),
        });
        out.push(Source {
            dir: crate::shares::share_dir(config, name),
            prefix: kind(w.shared),
            how: How::Tree { strip_ids: false },
            label: label("shared"),
        });
        if let Some(profile) = &a.profile {
            out.push(Source {
                dir: profile.join("sandboxes/docker"),
                prefix: kind(w.workspace),
                how: How::Workspaces,
                label: label("workspace"),
            });
        }
        out.push(Source {
            dir: data.join("space-archives").join(name),
            prefix: kind(w.set_aside),
            how: How::Tree { strip_ids: false },
            label: label("set aside"),
        });
        out.push(Source {
            dir: data.join("space-out").join(name),
            prefix: kind(w.set_aside),
            how: How::Tree { strip_ids: false },
            label: label("set aside"),
        });
    }
    out
}

/// The archive's agents: each with its folder (by its name, told apart when two share one) and its profile.
pub fn agents_of(config: &Config, w: &Words) -> Vec<AgentFolder> {
    let mut agents: Vec<&AgentConfig> = config.agents.values().collect();
    agents.sort_by_key(|a| (shown_name(a).to_lowercase(), a.name.clone()));
    let mut names = Names::default();
    let others = others_write(config);
    agents
        .into_iter()
        .map(|a| {
            let wanted = format!("{}/{}", clean(w.agents), clean(&shown_name(a)));
            let folder = match names.unique(&wanted) {
                same if same == wanted => same,
                _ => names.unique(&format!("{wanted} ({})", clean(&a.name))),
            };
            let profile = crate::agents_admin::editable(config, &a.name)
                .ok()
                .map(|m| crate::agents_admin::profile_folder(config, &m));
            AgentFolder { agent: a.name.clone(), name: shown_name(a), folder, profile, others_write: others.contains(&a.name.to_lowercase()) }
        })
        .collect()
}

/// The agents other people write to: the family's, the project agents, those a relative's agents message (a personal
/// agent shared read-only is not one: the relative only reads it).
pub fn others_write(config: &Config) -> HashSet<String> {
    let mut out: HashSet<String> = crate::family_agent::owns(config).into_iter().map(|a| a.to_lowercase()).collect();
    let world = crate::rules::World::of(config, false);
    out.extend(crate::rules::household_receivers(&world, &crate::rules::load(config)).into_iter().map(|a| a.to_lowercase()));
    for name in config.agents.keys() {
        if crate::project_agent::is_project(config, name) {
            out.insert(name.to_lowercase());
        }
    }
    out
}

pub fn shown_name(agent: &AgentConfig) -> String {
    if agent.display_name.trim().is_empty() {
        agent.name.clone()
    } else {
        agent.display_name.trim().to_string()
    }
}

// -- the walk -------------------------------------------------------------------------------------------------------

/// Folders a program fills that are nobody's own work.
const JUNK: [&str; 3] = ["node_modules", "__pycache__", "site-packages"];

struct Walker {
    limits: Limits,
    home: PathBuf,
    files: Vec<Planned>,
    names: Names,
    left: LeftOut,
    by_host: HashMap<PathBuf, usize>,
    roots: Vec<PathBuf>,
    /// Names looked at so far, and at most (then the walk stops: `left.walk_stopped`).
    seen: usize,
    max_seen: usize,
}

impl Walker {
    /// One more name looked at: false once past the most (the walk stops).
    fn look(&mut self, names: usize) -> bool {
        self.seen = self.seen.saturating_add(names);
        if self.seen > self.max_seen {
            self.left.walk_stopped = true;
        }
        !self.left.walk_stopped
    }

    /// What a folder holds, as many names as the walk may still look at.
    fn entries(&mut self, dir: &Dir) -> Option<std::collections::BTreeMap<std::ffi::OsString, Stat>> {
        if self.left.walk_stopped {
            return None;
        }
        let room = self.max_seen.saturating_sub(self.seen);
        let (entries, more) = dir.entries_at_most(room).ok()?;
        if more || !self.look(entries.len()) {
            self.left.walk_stopped = true;
        }
        Some(entries)
    }

    fn add(&mut self, root: usize, relative: PathBuf, name: String, st: &Stat) {
        if self.files.len() >= self.limits.max_files {
            self.left.over_limit += 1;
            return;
        }
        if st.size > self.limits.max_file {
            self.left.too_big.push(name);
            return;
        }
        let name = self.names.unique(&name);
        self.by_host.insert(self.home.join(&self.roots[root]).join(&relative), self.files.len());
        // a sparse file: what it takes on the disk (never 0 for a file that has bytes: its headers at least)
        let cost = if st.allocated > 0 { st.size.min(st.allocated) } else { st.size };
        self.files.push(Planned { root, relative, name, size: st.size, mtime: st.mtime, cost, photo: None });
    }

    fn link(&mut self, name: String) {
        self.left.links += 1;
        if self.left.link_names.len() < 50 {
            self.left.link_names.push(name);
        }
    }

    /// `dir` walked: its files planned under `prefix`, never through a link. `read`: where `dir` is below its root
    /// (the file is opened from there), `named`: its path in the archive below `prefix`.
    #[allow(clippy::too_many_arguments)]
    fn walk(&mut self, root: usize, dir: &Dir, read: &Path, named: &Path, prefix: &str, how: &How, depth: usize) {
        let Some(entries) = self.entries(dir) else { return };
        for (name, st) in entries {
            if self.left.walk_stopped && st.kind == Kind::Dir {
                continue; // what this folder holds is counted; its sub-folders are no longer walked
            }
            let text = name.to_string_lossy().into_owned();
            let (child, child_named) = (read.join(&name), named.join(&name));
            let shown = match how {
                How::Flat => format!("{prefix}/{}", clean(&text)),
                How::Tree { strip_ids } => {
                    let mut parts: Vec<String> =
                        child_named.components().map(|c| clean(&c.as_os_str().to_string_lossy())).collect();
                    if *strip_ids && st.kind == Kind::File {
                        if let Some(last) = parts.last_mut() {
                            *last = clean(without_stored_id(&text));
                        }
                    }
                    format!("{prefix}/{}", parts.join("/"))
                }
                How::Only(_) | How::Workspaces => continue,
            };
            match st.kind {
                Kind::Link => self.link(shown),
                Kind::Other => {}
                Kind::Dir => {
                    if text.starts_with('.') || JUNK.contains(&text.as_str()) || depth + 1 >= crate::beneath::MAX_DEPTH
                    {
                        continue;
                    }
                    if let Ok(sub) = dir.sub_one(&name) {
                        self.walk(root, &sub, &child, &child_named, prefix, how, depth + 1);
                    }
                }
                Kind::File => {
                    if crate::sent_files::secret_looking(&child_named) || text.ends_with(".part") {
                        self.left.secret_looking += 1;
                        continue;
                    }
                    self.add(root, child, shown, &st);
                }
            }
        }
    }

    /// One named file of a folder (`How::Only`), when it is a plain file there (a link on the way or in its place:
    /// counted, never followed).
    fn only(&mut self, root: usize, dir: &Dir, relative: &Path, name: String) {
        if !self.look(1) {
            return;
        }
        match dir.parent_of(relative) {
            Ok((parent, last)) => match parent.stat(&last) {
                Ok(st) if st.kind == Kind::File => self.add(root, relative.to_path_buf(), name, &st),
                Ok(st) if st.kind == Kind::Link => self.link(name),
                _ => {}
            },
            Err(err) if crate::beneath::refused(&err) => self.link(name),
            Err(_) => {}
        }
    }

    /// Each task's workspace of Hermes' sandboxes folder (`dir`, at `relative` below the root).
    fn workspaces(&mut self, root: usize, dir: &Dir, prefix: &str) {
        let Some(tasks) = self.entries(dir) else { return };
        for (task, st) in tasks {
            if self.left.walk_stopped {
                return;
            }
            let text = task.to_string_lossy().into_owned();
            match st.kind {
                Kind::Link => self.link(format!("{prefix}/{}", clean(&text))),
                Kind::Dir if !text.starts_with('.') => {
                    let Ok(folder) = dir.sub_one(&task) else { continue };
                    let workspace = OsStr::new("workspace");
                    match folder.stat(workspace) {
                        Ok(s) if s.kind == Kind::Dir => {
                            if let Ok(sub) = folder.sub_one(workspace) {
                                let read = PathBuf::from(&task).join(workspace);
                                let how = How::Tree { strip_ids: false };
                                self.walk(
                                    root,
                                    &sub,
                                    &read,
                                    Path::new(""),
                                    &format!("{prefix}/{}", clean(&text)),
                                    &how,
                                    2,
                                );
                            }
                        }
                        Ok(s) if s.kind == Kind::Link => self.link(format!("{prefix}/{}/workspace", clean(&text))),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

/// The plan: every folder walked, the files in parts. `home`: the place's home; nothing outside it is taken, and
/// nothing reached through a link below it.
pub fn make(config: &Config, w: &Words, home: &Path, limits: Limits) -> Plan {
    make_seeing(config, w, home, limits, MAX_SEEN)
}

/// [`make`], at most `max_seen` names looked at.
pub fn make_seeing(config: &Config, w: &Words, home: &Path, limits: Limits, max_seen: usize) -> Plan {
    let home_real = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let agents = agents_of(config, w);
    let mut walker = Walker {
        limits,
        home: home_real.clone(),
        files: Vec::new(),
        names: Names::default(),
        left: LeftOut::default(),
        by_host: HashMap::new(),
        roots: Vec::new(),
        seen: 0,
        max_seen,
    };
    for source in sources(config, &agents, w) {
        if walker.left.walk_stopped {
            break;
        }
        let Some(relative) = below(&source.dir, home, &home_real) else {
            if source.dir.exists() {
                walker.left.outside.push(source.label.clone());
            }
            continue;
        };
        let dir = match open_below(&home_real, &relative) {
            Ok(dir) => dir,
            Err(err) if crate::beneath::refused(&err) => {
                walker.link(source.prefix.clone());
                continue;
            }
            Err(_) => continue,
        };
        let root = match walker.roots.iter().position(|r| *r == relative) {
            Some(i) => i,
            None => {
                walker.roots.push(relative);
                walker.roots.len() - 1
            }
        };
        match &source.how {
            How::Only(files) => {
                for (relative, name) in files {
                    walker.only(root, &dir, relative, format!("{}/{name}", source.prefix));
                }
            }
            How::Workspaces => walker.workspaces(root, &dir, &source.prefix),
            how => walker.walk(root, &dir, Path::new(""), Path::new(""), &source.prefix, how, 0),
        }
    }
    // the conversations' stores: what the first part's conversations take, about
    let essentials: u64 = agents
        .iter()
        .filter_map(|a| a.profile.as_ref())
        .filter_map(|p| std::fs::metadata(p.join("state.db")).ok())
        .map(|m| m.len())
        .sum::<u64>()
        + 64 * 1024;
    let first_entries = 6 + 2 * agents.len(); // README, settings, manifest, family notes, discussions…
    let parts = split(&walker.files, essentials, first_entries, limits.part_bytes, PART_ENTRIES);
    Plan {
        home: home_real,
        roots: walker.roots,
        files: walker.files,
        parts,
        agents,
        left_out: walker.left,
        essentials,
        by_host: walker.by_host,
        photos: HashMap::new(),
        first_entries,
        limits,
    }
}

/// The files in parts of about `part_bytes` each and at most `max_entries` entries (its README with them), in their
/// order; the first part also holds `first` bytes in `first_entries` entries.
pub fn split(files: &[Planned], first: u64, first_entries: usize, part_bytes: u64, max_entries: usize) -> Vec<Part> {
    let mut parts = Vec::new();
    let (mut start, mut bytes, mut entries) = (0, first, first_entries);
    for (i, f) in files.iter().enumerate() {
        let size = f.cost + 128; // its headers in the zip, about
        let full = (bytes > 0 && bytes + size > part_bytes) || entries + 2 > max_entries;
        if full && (i > start || !parts.is_empty() || first > 0) {
            parts.push(Part { files: start..i, bytes });
            start = i;
            bytes = 0;
            entries = 0;
        }
        bytes += size;
        entries += 1;
    }
    parts.push(Part { files: start..files.len(), bytes });
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(size: u64) -> Planned {
        Planned { root: 0, relative: PathBuf::from("f"), name: "f".into(), size, mtime: 0, cost: size, photo: None }
    }

    #[test]
    fn names_are_safe_everywhere_and_never_twice() {
        assert_eq!(clean("a/b\\c:d*e?f\"g<h>i|j"), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(clean("  .. "), "_");
        assert_eq!(clean("fin. "), "fin");
        assert_eq!(clean("tab\there"), "tab_here");
        let long = format!("{}.pdf", "x".repeat(150));
        assert_eq!(clean(&long).chars().count(), 100);
        assert!(clean(&long).ends_with(".pdf"));
        let mut names = Names::default();
        assert_eq!(names.unique("A/photo.jpg"), "A/photo.jpg");
        assert_eq!(names.unique("A/Photo.jpg"), "A/Photo (2).jpg");
        assert_eq!(names.unique("A/photo.jpg"), "A/photo (3).jpg");
        assert_eq!(names.unique("A/notes"), "A/notes");
        assert_eq!(without_stored_id("0a1b2c3d4e5f-devis.pdf"), "devis.pdf");
        assert_eq!(without_stored_id("devis.pdf"), "devis.pdf");
    }

    #[test]
    fn parts_hold_about_their_size_and_the_first_its_conversations() {
        let files: Vec<Planned> = [300, 300, 300, 2000, 100].iter().map(|s| planned(*s)).collect();
        let parts = split(&files, 300, 4, 1000, PART_ENTRIES);
        let ranges: Vec<_> = parts.iter().map(|p| p.files.clone()).collect();
        assert_eq!(ranges, vec![0..1, 1..3, 3..4, 4..5]);
        assert!(parts[0].bytes >= 700);
        // everything small: one part
        assert_eq!(split(&files[..2], 10, 4, 1 << 30, PART_ENTRIES).len(), 1);
        // nothing at all: one part still (the conversations)
        assert_eq!(split(&[], 10, 4, 1000, PART_ENTRIES).len(), 1);
    }

    /// Never a ZIP64: a part holds at most its entries, whatever their size (the first one's own entries counted).
    #[test]
    fn a_part_holds_at_most_its_entries() {
        let files: Vec<Planned> = (0..25).map(|_| planned(1)).collect();
        let parts = split(&files, 10, 6, 1 << 30, 10);
        let ranges: Vec<_> = parts.iter().map(|p| p.files.clone()).collect();
        // the first: its 6 entries, 3 files and the manifest; then 9 files and the part's README each
        assert_eq!(ranges, vec![0..3, 3..12, 12..21, 21..25]);
    }

    /// A sparse file weighs what it takes on the disk; its whole size is still read.
    #[test]
    fn a_sparse_file_weighs_what_it_takes() {
        let mut sparse = planned(3_900_000_000);
        sparse.cost = 4096;
        let parts = split(&[sparse, planned(10)], 0, 4, 1_000_000, PART_ENTRIES);
        assert_eq!(parts.len(), 1, "{parts:?}");
    }
}
