//! Per-place memory of public search shapes. Only a closed vocabulary reaches disk or the model.
pub mod catalog;
pub mod settings;
pub mod shape;

// Group experiments have no production transport or scheduler.
#[cfg(test)]
mod group;
#[cfg(test)]
mod mix;

use crate::profile_files;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use shape::host_root;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    route: Option<String>,
    // Only opaque fingerprints of attempted suggestions. No route or page data on a failed visit.
    #[serde(default)]
    failures: std::collections::BTreeMap<String, u8>,
}

impl Local {
    fn blocked(&self, target: &str, route: &str) -> bool {
        self.failures.get(&digest(&format!("{target} {route}"))).is_some_and(|count| *count >= 2)
    }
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
}

pub struct Memory {
    folder: PathBuf,
    catalog: catalog::Catalog,
    // Source and suggested shape, never the filled URL.
    offered: Option<(String, String, String)>,
}

impl Memory {
    pub fn new(folder: PathBuf) -> Self {
        Self { catalog: catalog::Catalog::load(&folder), folder, offered: None }
    }

    /// Avoid the extra reads entirely outside the signed host set. Recheck the live host
    /// inside the isolated world before reading the DOM, including after a redirect.
    pub fn probe_script(&mut self, host: &str, guard: &str) -> Option<String> {
        if !self.catalog.approved(&self.folder, host) {
            self.offered = None;
            return None;
        }
        let expected = serde_json::to_string(host).ok()?;
        let dates = serde_json::to_string(&self.catalog.scope(host).dates()).ok()?;
        Some(format!(
            "(() => {{ const signedDateFields={dates}; const check=JSON.parse({guard}); check.siteMemory=location.hostname==={expected}?{}:null; return JSON.stringify(check); }})()",
            include_str!("site_memory/probe.js")
        ))
    }

    fn file(&self, host: &str) -> PathBuf {
        self.folder.join(digest(host))
    }
    fn local(&self, host: &str) -> Local {
        fs::read(self.file(host)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn suggestion(&mut self, host: &str) -> Option<(String, String)> {
        let local = self.local(host);
        if let Some(route) =
            local.route.clone().filter(|s| self.catalog.has_dictionary() && self.catalog.scope(host).valid(s))
        {
            return Some((host.into(), route));
        }
        let (target, route) = self.catalog.lookup(&self.folder, host)?;
        if local.blocked(target, route) {
            return None;
        }
        Some((target.into(), route.into()))
    }

    fn update(&mut self, source: &str, target: &str, route: &str, success: bool) -> std::io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let _lock = profile_files::lock(&self.folder)?;
        let mut local = self.local(source);
        let id = digest(&format!("{target} {route}"));
        if success {
            let cleared = local.failures.remove(&id).is_some();
            if local.route.as_deref() == Some(route) && !cleared {
                return Ok(());
            }
            local.route = Some(route.to_owned());
        } else {
            // The caller already matched the exact route against a one-use offer. This
            // also covers declarations that never became a local or catalog entry.
            let count = local.failures.entry(id).or_default();
            *count = count.saturating_add(1);
            if *count >= 2 && target == source && local.route.as_deref() == Some(route) {
                local.route = None;
            }
        }
        profile_files::write_atomic_with(&self.file(source), &serde_json::to_vec(&local)?, 0o600)
    }

    /// Input only from the isolated page probe after a clear guard verdict.
    /// No evidence (including an abandoned run) is neither success nor failure.
    pub fn observe(&mut self, probe: &Value, navigate: bool) -> Option<String> {
        let Ok(page) = serde_json::from_value::<Page>(probe.clone()) else {
            self.offered = None;
            return None;
        };
        let host = &page.host;
        host_root(host)?;
        if !self.catalog.approved(&self.folder, host) {
            self.offered = None;
            return None;
        }
        if let Some(route) = self.catalog.scope(host).shape(&page.path, page.keys.iter().map(String::as_str)) {
            let attempted = self.offered.as_ref().filter(|(_, t, r)| t == host && r == &route).cloned();
            // A redirect to a different shape is not proof of the offered route. Re-reading
            // that document must not teach it either.
            if self.offered.is_some() && attempted.is_none() {
                return None;
            }
            if self.catalog.has_dictionary() && page.guest && page.status == 200 && page.results && !page.empty {
                self.offered = None;
                let _ = self.update(host, host, &route, true);
                if let Some((source, _, _)) = attempted.filter(|(source, _, _)| source != host) {
                    // A working cross-host catalog hint clears any previous miss.
                    let _ = self.reset_miss(&source, host, &route);
                }
            } else if page.empty {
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
            let route = self.catalog.declared(host, &path, &name)?;
            if self.local(host).blocked(host, &route) {
                return None;
            }
            Some((host.clone(), route))
        })?;
        let line = self.catalog.scope(&target).hint(&target, &route)?;
        self.offered = Some((host.clone(), target, route));
        Some(line)
    }

    fn reset_miss(&self, host: &str, target: &str, route: &str) -> std::io::Result<()> {
        let _lock = profile_files::lock(&self.folder)?;
        let mut local = self.local(host);
        if local.failures.remove(&digest(&format!("{target} {route}"))).is_some() {
            profile_files::write_atomic_with(&self.file(host), &serde_json::to_vec(&local)?, 0o600)?;
        }
        Ok(())
    }
}

pub fn directory(config: &crate::config::Config) -> PathBuf {
    Path::new(&config.data_dir()).join("site-memory")
}
