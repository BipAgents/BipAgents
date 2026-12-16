//! Per-place memory of public search shapes. Only a closed vocabulary reaches disk or the model.
pub mod catalog;
pub mod settings;
pub mod shape;
mod trip;
mod values;
mod watch;

// Group experiments have no production transport or scheduler.
#[cfg(test)]
mod group;
#[cfg(test)]
mod mix;
#[cfg(test)]
mod publication_tests;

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
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    codes: std::collections::BTreeMap<String, String>,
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
    #[serde(default)]
    redirected: bool,
    meaning: Option<Value>,
    codes: Option<[String; 2]>,
    declared: Option<(String, String)>,
}

pub struct Memory {
    folder: PathBuf,
    catalog: catalog::Catalog,
    // Source and suggested shape, never the filled URL.
    expected: Option<trip::Expected>,
    rejected: bool,
    offered: Option<(String, String, String)>,
}

impl Memory {
    pub fn new(folder: PathBuf) -> Self {
        Self { catalog: catalog::Catalog::load(&folder), folder, rejected: false, offered: None, expected: None }
    }

    /// Avoid the extra reads entirely outside the signed host set. Recheck the live host
    /// inside the isolated world before reading the DOM, including after a redirect.
    pub fn probe_script(&mut self, host: &str, guard: &str) -> Option<String> {
        self.probe_navigation(host, guard, None)
    }

    pub fn probe_navigation(&mut self, host: &str, guard: &str, request: Option<&str>) -> Option<String> {
        if !self.catalog.approved(&self.folder, host) {
            self.offered = None;
            return None;
        }
        // A form submission can move to the signed results host before the
        // next explicit navigate. Never inspect a third origin after a redirect.
        let mut other = self.catalog.lookup(&self.folder, host).map(|(target, _)| target.to_owned());
        let mut following = false;
        if let Some((source, target, route)) = &self.offered {
            if let Some(raw) = request {
                following = target == host
                    && url::Url::parse(raw).is_ok_and(|url| {
                        let mut keys = url.query_pairs().map(|(k, _)| k.into_owned()).collect::<Vec<_>>();
                        keys.sort();
                        let mut words = route.split(' ');
                        url.scheme() == "https"
                            && url.host_str() == Some(host)
                            && words.next() == Some(url.path())
                            && keys
                                .iter()
                                .map(String::as_str)
                                .eq(words.map(|w| w.split(':').next().unwrap_or_default()))
                            && self.expected.as_ref().is_none_or(|e| digest(url.as_str()) == e.url_hash)
                    });
                if following && source != target && self.catalog.approved(&self.folder, source) {
                    other = Some(source.clone());
                }
                if !following {
                    self.offered = None;
                    self.expected = None;
                }
            }
        }
        let expected = serde_json::to_string(host).ok()?;
        let mut allowed = format!("location.hostname==={expected}?{}", self.probe_for(host)?);
        if let Some(target) = other.filter(|target| target != host) {
            let destination = serde_json::to_string(&target).ok()?;
            allowed.push_str(&format!(":location.hostname==={destination}?{}", self.probe_for(&target)?));
        }
        Some(format!(
            "(() => {{ const check=JSON.parse({guard}); const config={allowed}:null; \
             if (config) {{ const [signedDateFields,signedPair,expectedTrip]=config; const following={following}; const meaning=({}); check.siteMemory=({}); }} \
             else {{ check.siteMemory=null; }} return JSON.stringify(check); }})()",
            include_str!("site_memory/meaning.js"),include_str!("site_memory/probe.js")
        ))
    }

    fn probe_for(&self, host: &str) -> Option<String> {
        let check = self.offered.as_ref().filter(|(_, t, _)| t == host).and(self.expected.as_ref()).map(|e| &e.check);
        serde_json::to_string(&(self.catalog.scope(host).dates(), self.catalog.pair(host), check)).ok()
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

    fn update(
        &mut self,
        source: &str,
        target: &str,
        route: &str,
        success: bool,
        codes: Option<&[String; 2]>,
    ) -> std::io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let _lock = profile_files::lock(&self.folder)?;
        let mut local = self.local(source);
        let id = digest(&format!("{target} {route}"));
        if success {
            let learned = codes.zip(self.catalog.table(target)).is_some_and(|(ids, t)| t.learn(&mut local, ids));
            let cleared = local.failures.remove(&id).is_some();
            if local.route.as_deref() == Some(route) && !cleared && !learned {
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
        self.observe_trip(probe, navigate, None)
    }

    pub fn observe_trip(&mut self, probe: &Value, navigate: bool, trip: Option<&Value>) -> Option<String> {
        // A later tool may see the completed page for this same offer.
        if probe["pending"] == true {
            return None;
        }
        let Ok(page) = serde_json::from_value::<Page>(probe.clone()) else {
            self.offered = None;
            return None;
        };
        if navigate {
            self.rejected = false;
        }
        if self.rejected {
            return None;
        }
        let host = &page.host;
        host_root(host)?;
        if !self.catalog.approved(&self.folder, host) {
            self.offered = None;
            return None;
        }
        if page.redirected && page.path == "/" && page.keys.is_empty() && page.status == 200 {
            if let Some((source, target, route)) = self.offered.take().filter(|(s, t, _)| s == host || t == host) {
                let _ = self.update(&source, &target, &route, false, None);
            }
            return None;
        }
        if let Some(route) = self.catalog.scope(host).shape(&page.path, page.keys.iter().map(String::as_str)) {
            let attempted = self.offered.as_ref().filter(|(_, t, r)| t == host && r == &route).cloned();
            // A redirect to a different shape is not proof of the offered route. Re-reading
            // that document must not teach it either.
            if self.offered.is_some() && attempted.is_none() {
                return None;
            }
            let state = page.meaning.as_ref().and_then(|v| v["state"].as_str());
            if let Some((source, target, route)) = attempted.as_ref() {
                if page.status == 200 && page.empty {
                    // A valid search with no inventory consumes the offer without teaching a route.
                    self.offered = None;
                    self.expected = None;
                    let _ = self.reset_miss(source, target, route);
                    return None;
                }
                if page.status == 200 && state == Some("wrong-city") {
                    let index = page.meaning.as_ref()?.get("index")?.as_u64()? as usize;
                    let code = self.expected.as_ref()?.codes.get(index)?.clone();
                    self.offered = None;
                    self.rejected = true;
                    let _ = self.update(target, target, &format!("code {code}"), false, None);
                    return None;
                }
                if matches!(page.status, 400 | 404 | 410 | 422)
                    || (page.status == 200 && matches!(state, Some("wrong-day" | "wrong-count" | "wrong-route")))
                {
                    self.offered = None;
                    self.rejected = true;
                    let _ = self.update(source, target, route, false, None);
                    return None;
                }
            }
            if state.is_some_and(|s| s != "ok") {
                return None;
            }
            if self.catalog.has_dictionary() && page.guest && page.status == 200 && page.results && !page.empty {
                self.offered = None;
                let codes = page.codes.as_ref().filter(|_| self.catalog.value_route(host) == Some(&route));
                let _ = self.update(host, host, &route, true, codes);
                if let Some((source, _, _)) = attempted.filter(|(source, _, _)| source != host) {
                    // A working cross-host catalog hint clears any previous miss.
                    let _ = self.reset_miss(&source, host, &route);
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
        if !self.catalog.allowed("route", &target, &route) {
            return None;
        }
        self.expected = None;
        let scope = self.catalog.scope(&target);
        let line =
            if let Some(line) = scope.hint(&target, &route) {
                line
            } else {
                if self.catalog.value_route(&target) != Some(&route) {
                    return None;
                }
                let local = self.local(&target);
                let (line, expected) = self.catalog.table(&target)?.hint(&target, scope, &route, &local, trip?)?;
                if expected.codes.iter().any(|fp| {
                    local.blocked(&target, &format!("code {fp}")) || !self.catalog.allowed("code", &target, fp)
                }) {
                    return None;
                }
                self.expected = Some(expected);
                line
            };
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
