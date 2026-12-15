//! Per-place memory of public search shapes. Only a closed vocabulary reaches disk or the model.
pub mod catalog;
pub mod shape;

/// Reserved for a future, independently reviewed contribution mechanism.
pub trait Contribution: Send + Sync {}

use crate::profile_files;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use shape::{hint, host_root, shape, valid_shape};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Keep the existing guard observation and its timing. A failed optional probe changes no guard verdict.
pub fn with_probe(script: &str) -> String {
    format!(
        "(() => {{ const check=JSON.parse({script}); check.siteMemory={}; return JSON.stringify(check); }})()",
        include_str!("site_memory/probe.js")
    )
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    route: Option<String>,
    failures: u8,
    // Suppress a broken catalog entry until its content changes, even after a restart.
    suppressed: Option<String>,
}

fn digest(s: &str) -> String {
    hex::encode(Sha256::digest(s))
}

#[derive(Deserialize)]
struct Page {
    guest: bool,
    host: String,
    path: String,
    keys: Vec<String>,
    status: u16,
    #[serde(default)]
    results: bool,
    #[serde(default)]
    empty: bool,
    declared: Option<(String, String)>,
    cities: Option<[(String, String); 2]>,
}

pub struct Memory {
    folder: PathBuf,
    catalog: catalog::Catalog,
    // Never serialized. This cache disappears when the browser process exits.
    cities: std::collections::HashMap<(String, String), uuid::Uuid>,
    // Source and suggested shape, never the filled URL.
    offered: Option<(String, String, String)>,
}

impl Memory {
    pub fn new(folder: PathBuf) -> Self {
        Self { catalog: catalog::Catalog::load(&folder), folder, cities: Default::default(), offered: None }
    }

    pub fn city_id(&self, host: &str, city: &str) -> Option<uuid::Uuid> {
        self.cities.get(&(host.to_owned(), city.to_lowercase())).copied()
    }

    fn file(&self, host: &str) -> PathBuf {
        self.folder.join(digest(host))
    }
    fn local(&self, host: &str) -> Local {
        fs::read(self.file(host)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn suggestion(&mut self, host: &str) -> Option<(String, String)> {
        let local = self.local(host);
        if let Some(route) = local.route.filter(|s| valid_shape(s)) {
            return Some((host.into(), route));
        }
        let (target, route) = self.catalog.lookup(&self.folder, host)?;
        if local.suppressed == Some(digest(&format!("{target} {route}"))) {
            return None;
        }
        Some((target.into(), route.into()))
    }

    fn update(&mut self, source: &str, target: &str, route: &str, success: bool) -> std::io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let _lock = profile_files::lock(&self.folder)?;
        let mut local = self.local(source);
        if success {
            if local.route.as_deref() == Some(route) && local.failures == 0 {
                return Ok(());
            }
            local = Local { route: Some(route.to_owned()), ..Default::default() };
        } else {
            if self.suggestion(source).as_ref().is_none_or(|(t, r)| t != target || r != route) {
                return Ok(());
            }
            local.failures = local.failures.saturating_add(1);
            if local.failures >= 2 {
                local = Local::default();
                if let Some((t, r)) = self.catalog.lookup(&self.folder, source) {
                    if (target, route) == (t, r) {
                        local.suppressed = Some(digest(&format!("{target} {route}")))
                    }
                }
                if local.suppressed.is_none() {
                    return fs::remove_file(self.file(source));
                }
            }
        }
        profile_files::write_atomic_with(&self.file(source), &serde_json::to_vec(&local)?, 0o600)
    }

    /// Input only from the isolated guest probe after a clear guard verdict.
    /// No evidence (including an abandoned run) is neither success nor failure.
    pub fn observe(&mut self, probe: &Value, navigate: bool) -> Option<String> {
        let Ok(page) = serde_json::from_value::<Page>(probe.clone()) else {
            self.offered = None;
            return None;
        };
        if !page.guest && (page.path != "/" || !page.keys.is_empty()) {
            self.offered = None;
            return None;
        }
        let host = &page.host;
        host_root(host)?;
        if !self.catalog.approved(&self.folder, host) {
            self.offered = None;
            return None;
        }
        if let Some(route) = shape(&page.path, page.keys.iter().map(String::as_str)) {
            let attempted = self.offered.as_ref().filter(|(_, t, r)| t == host && r == &route).cloned();
            // A redirect to a different shape is not proof of the offered route. Re-reading
            // that document must not teach it either.
            if self.offered.is_some() && attempted.is_none() {
                return None;
            }
            if page.status == 200 && page.results && !page.empty {
                self.offered = None;
                let _ = self.update(host, host, &route, true);
                if let Some(pairs) = page.cities {
                    for (city, id) in pairs {
                        if self.cities.len() < 128
                            && city.len() <= 96
                            && city.chars().all(|c| c.is_alphabetic() || c == ' ')
                        {
                            if let Ok(id) = uuid::Uuid::parse_str(&id) {
                                self.cities.insert((host.clone(), city.to_lowercase()), id);
                            }
                        }
                    }
                }
                if let Some((source, _, _)) = attempted.filter(|(source, _, _)| source != host) {
                    // A working cross-host catalog hint clears any previous miss.
                    let _ = self.reset_miss(&source);
                }
            } else if page.status == 200 && page.empty {
                // A valid search with no stock says nothing about the route's health.
                self.offered = None;
            } else if matches!(page.status, 400 | 404 | 410 | 422) {
                if let Some((source, target, route)) = attempted {
                    self.offered = None;
                    let _ = self.update(&source, &target, &route, false);
                }
            }
            return None;
        }
        if !navigate {
            return None;
        }
        self.offered = None;
        if page.path != "/" || !page.keys.is_empty() || page.status != 200 {
            return None;
        }
        let (target, route) = self.suggestion(host).or_else(|| {
            if !page.guest {
                return None;
            }
            let (path, name) = page.declared?;
            let route = self.catalog.declared(&path, &name)?;
            if self.local(host).suppressed == Some(digest(&format!("{host} {route}"))) {
                return None;
            }
            Some((host.clone(), route))
        })?;
        let line = hint(&target, &route)?;
        self.offered = Some((host.clone(), target, route));
        Some(line)
    }

    fn reset_miss(&self, host: &str) -> std::io::Result<()> {
        let _lock = profile_files::lock(&self.folder)?;
        let local = self.local(host);
        if local.route.is_none() && local.failures > 0 {
            fs::remove_file(self.file(host))?
        }
        Ok(())
    }
}

pub fn directory(config: &crate::config::Config) -> PathBuf {
    Path::new(&config.data_dir()).join("site-memory")
}
