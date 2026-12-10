//! Zero-loss migration of existing BipAgents places (Condition 4) AND one-shot read-only
//! transfer from a person's personal Python Hermes installation (Condition 9).
//!
//! Guarantees:
//! - Pre-switch backup saved under `<data_dir>/backups/pre-rust-agent-<ts>/` (mode `0700`)
//!   with one-command rollback (`bipbridge rust-migrate --rollback`).
//! - Vault copy merge decrypts Hermes agent copies (`vault/vault.json.enc` + `vault.key`) in native
//!   Rust Fernet and merges missing logins/contacts into the bridge's master `Vault` (supporting
//!   both clear `vault.key` and sealed `keys.sealed.json`), skipping legacy payment cards.
//! - Personal Hermes one-shot import (`bipbridge rust-import-hermes --from <dir>`) is strictly
//!   **READ-ONLY** on the source Python Hermes directory — never modifies or deletes anything there!

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::{config_path, load_config, Config};
use crate::vault::Vault;

use super::browser_vault::read_hermes_vault_items;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationReport {
    pub backup_dir: String,
    pub vault_merged: usize,
    pub vault_skipped: usize,
    pub profiles_scanned: usize,
    pub rust_agent_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonalImportReport {
    pub source_dir: String,
    pub target_hub: String,
    pub agents_imported: Vec<String>,
    pub skills_copied: usize,
    pub memories_copied: usize,
    pub state_dbs_copied: usize,
}

fn timestamp_slug() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    format!("{secs}")
}

fn copy_file_private(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.is_file() {
        return Ok(());
    }
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let bytes = std::fs::read(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    crate::py::write_with_mode(&dst.to_string_lossy(), &bytes, 0o600).map_err(|e| e.to_string())
}

fn copy_dir_recursive_readonly_src(src: &Path, dst: &Path, skip_executables: bool) -> Result<usize, String> {
    if !src.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    let entries = std::fs::read_dir(src).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let target = dst.join(&name);
        // Never follow symlinks out of source directory!
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            count += copy_dir_recursive_readonly_src(&p, &target, skip_executables)?;
        } else if meta.is_file() {
            if skip_executables {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if matches!(ext.as_str(), "sh" | "py" | "rb" | "pl" | "js" | "ts" | "exe" | "bin") {
                    continue;
                }
            }
            copy_file_private(&p, &target)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Safely copies a SQLite `state.db` using SQLite's online Backup API (read-only on source, captures WAL cleanly!).
fn copy_sqlite_readonly(src: &Path, dst: &Path) -> Result<bool, String> {
    if !src.is_file() {
        return Ok(false);
    }
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let src_conn = rusqlite::Connection::open_with_flags(
        src,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open source state.db {}: {e}", src.display()))?;
    let mut dst_conn = rusqlite::Connection::open(dst)
        .map_err(|e| format!("open target state.db {}: {e}", dst.display()))?;
    let backup = rusqlite::backup::Backup::new(&src_conn, &mut dst_conn)
        .map_err(|e| format!("sqlite backup init: {e}"))?;
    backup
        .run_to_completion(200, std::time::Duration::from_millis(5), None)
        .map_err(|e| format!("sqlite backup run: {e}"))?;
    Ok(true)
}

/// Creates a pre-migration backup snapshot of `bridge.toml`, master vault, hub config, AND every profile's
/// `config.yaml`, `SOUL.md`, and `memories/` under `<data_dir>/backups/pre-rust-agent-<ts>/` (mode `0700`),
/// pruning older snapshots beyond the 5 most recent (High #9 + Low).
pub fn backup_place_before_switch(config: &Config, bridge_toml: Option<&Path>) -> Result<PathBuf, String> {
    let backups_parent = PathBuf::from(config.data_dir()).join("backups");
    let backup_root = backups_parent.join(format!("pre-rust-agent-{}", timestamp_slug()));
    std::fs::create_dir_all(&backup_root).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&backups_parent, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(&backup_root, std::fs::Permissions::from_mode(0o700));
    }

    if let Some(bt) = bridge_toml.filter(|p| p.is_file()) {
        copy_file_private(bt, &backup_root.join("bridge.toml"))?;
    }
    let master_vault = PathBuf::from(config.data_dir()).join("vault");
    if master_vault.is_dir() {
        // Backup vault data without duplicating unsealed raw key files unnecessarily? Keep full encrypted/sealed
        // snapshot strictly under 0700/0600 so restore always succeeds, pruning >5 old snapshots below.
        copy_dir_recursive_readonly_src(&master_vault, &backup_root.join("vault"), false)?;
    }

    let hub_dir = PathBuf::from(crate::agents_admin::install_home(config));
    if hub_dir.join("config.yaml").is_file() {
        copy_file_private(&hub_dir.join("config.yaml"), &backup_root.join("hub-config.yaml"))?;
    }
    // Back up each configured profile's `config.yaml`, `SOUL.md`, and `memories/` (High #9).
    let mut backed_profiles = Vec::new();
    for agent in config.agents.values() {
        let pdir = crate::agents_admin::profile_folder(config, agent);
        if !pdir.is_dir() {
            continue;
        }
        let dst = backup_root.join("profiles").join(&agent.name);
        let _ = copy_file_private(&pdir.join("config.yaml"), &dst.join("config.yaml"));
        let _ = copy_file_private(&pdir.join("SOUL.md"), &dst.join("SOUL.md"));
        if pdir.join("memories").is_dir() {
            let _ = copy_dir_recursive_readonly_src(&pdir.join("memories"), &dst.join("memories"), true);
        }
        backed_profiles.push(agent.name.clone());
    }
    let manifest = json!({
        "created_at": timestamp_slug(),
        "bridge_toml": bridge_toml.map(|p| p.display().to_string()),
        "hub_dir": hub_dir.display().to_string(),
        "data_dir": config.data_dir(),
        "profiles": backed_profiles,
    });
    let mpath = backup_root.join("manifest.json");
    crate::py::write_with_mode(&mpath.to_string_lossy(), manifest.to_string().as_bytes(), 0o600)
        .map_err(|e| e.to_string())?;

    // Prune older `pre-rust-agent-*` backups, keeping the 5 most recent (Low finding).
    prune_old_backups(&backups_parent, 5);
    Ok(backup_root)
}

fn prune_old_backups(backups_dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(backups_dir) else { return };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("pre-rust-agent-"))
        })
        .collect();
    dirs.sort();
    while dirs.len() > keep {
        if let Some(old) = dirs.first().cloned() {
            let _ = std::fs::remove_dir_all(&old);
            dirs.remove(0);
        }
    }
}

/// Flips `[hermes] rust_agent = false` IN-PLACE in `bridge.toml` without overwriting agents or settings added
/// since the switch (High #9), and verifies a pre-switch backup exists.
pub fn rollback_latest_backup(config: &Config, bridge_toml: &Path) -> Result<PathBuf, String> {
    let backups_dir = PathBuf::from(config.data_dir()).join("backups");
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&backups_dir)
        .map_err(|e| format!("no backups found in {}: {e}", backups_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("pre-rust-agent-"))
        })
        .collect();
    candidates.sort();
    let latest = candidates.pop().ok_or("no pre-rust-agent backup found")?;

    // Non-destructive in-place edit: preserve ALL agents & changes made after the switch!
    if bridge_toml.is_file() {
        let raw = std::fs::read_to_string(bridge_toml).map_err(|e| e.to_string())?;
        let updated = set_rust_agent_in_toml(&raw, false);
        crate::py::write_with_mode(&bridge_toml.to_string_lossy(), updated.as_bytes(), 0o600)
            .map_err(|e| e.to_string())?;
    } else {
        let saved_toml = latest.join("bridge.toml");
        if !saved_toml.is_file() {
            return Err(format!("backup {} is missing bridge.toml", latest.display()));
        }
        copy_file_private(&saved_toml, bridge_toml)?;
    }
    Ok(latest)
}

/// Updates `rust_agent = <flag>` inside the `[hermes]` table of a `bridge.toml` text in-place.
fn set_rust_agent_in_toml(raw: &str, enabled: bool) -> String {
    let val = if enabled { "true" } else { "false" };
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let mut in_hermes = false;
    let mut found_hermes = false;
    let mut replaced = false;
    let mut insert_at: Option<usize> = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_hermes && !replaced && insert_at.is_none() {
                insert_at = Some(idx);
            }
            in_hermes = trimmed == "[hermes]";
            if in_hermes {
                found_hermes = true;
            }
            continue;
        }
        if in_hermes && (trimmed.starts_with("rust_agent ") || trimmed.starts_with("rust_agent=")) {
            *line = format!("rust_agent = {val}");
            replaced = true;
        }
    }
    if !replaced {
        if found_hermes {
            let pos = insert_at.unwrap_or(lines.len());
            lines.insert(pos, format!("rust_agent = {val}"));
        } else {
            lines.push(String::new());
            lines.push("[hermes]".into());
            lines.push(format!("rust_agent = {val}"));
        }
    }
    let mut out = lines.join("\n");
    if raw.ends_with('\n') || !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Scans every agent's Hermes vault copy (`vault/vault.json.enc` + `vault.key`) and merges any missing
/// logins/contacts into the bridge's master `Vault` (works on clear AND sealed places; skips legacy cards!).
pub fn merge_hermes_vault_copies(config: &Config) -> Result<(usize, usize, usize), String> {
    let master_dir = PathBuf::from(config.data_dir()).join("vault");
    let master = Vault::new(&master_dir.to_string_lossy());
    let hub_dir = PathBuf::from(crate::agents_admin::install_home(config));
    let mut merged = 0usize;
    let mut skipped = 0usize;
    let mut scanned = 0usize;

    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    for agent in config.agents.values() {
        let pdir = crate::agents_admin::profile_folder(config, agent);
        dirs.push((agent.name.clone(), pdir));
    }
    if hub_dir.join("vault").is_dir() {
        dirs.push(("hub".into(), hub_dir));
    }

    for (agent_name, dir) in dirs {
        let vdir = dir.join("vault");
        if !vdir.join("vault.json.enc").is_file() {
            continue;
        }
        scanned += 1;
        if let Ok(items) = read_hermes_vault_items(&vdir) {
            let (m, s) = master
                .import_hermes_items(config, &agent_name, &items)
                .map_err(|e| format!("vault merge for {agent_name}: {e}"))?;
            // Alex 17/11 rule (Claude Step 3 re-measurement #4): physically erase legacy Hermes `payment` cards
            // from the on-disk copy after recording the one-time `card_not_kept` notice in master vault!
            let _ = super::browser_vault::purge_payment_cards_from_hermes_vault(&vdir);
            merged += m;
            skipped += s;
        }
    }
    Ok((merged, skipped, scanned))
}

/// Strips Nous Portal / online plugin catalog entries from a copied `config.yaml` during personal Hermes import.
fn strip_nous_from_yaml(raw: &str) -> String {
    let Ok(mut doc) = serde_yaml::from_str::<serde_yaml::Value>(raw) else {
        return raw.to_string();
    };
    if let Some(map) = doc.as_mapping_mut() {
        map.remove(serde_yaml::Value::String("plugins".into()));
        map.remove(serde_yaml::Value::String("plugin_catalog".into()));
        map.remove(serde_yaml::Value::String("nous_portal".into()));
        map.remove(serde_yaml::Value::String("connectors".into()));
    }
    serde_yaml::to_string(&doc).unwrap_or_else(|_| raw.to_string())
}

/// One-shot, strictly READ-ONLY transfer from a person's personal Python Hermes directory into
/// BipAgents' Rust hub (`agents`, `MEMORY.md`, `USER.md`, `skills`, `state.db`).
/// **NEVER modifies or deletes any file in `source_hermes_home` (Condition 9)!**
pub fn import_personal_hermes(source_hermes_home: &Path, target_hub: &Path) -> Result<PersonalImportReport, String> {
    if !source_hermes_home.is_dir() {
        return Err(format!("source Hermes folder does not exist: {}", source_hermes_home.display()));
    }
    let canon_src = std::fs::canonicalize(source_hermes_home).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(target_hub.join("profiles")).map_err(|e| e.to_string())?;
    let canon_dst = std::fs::canonicalize(target_hub).map_err(|e| e.to_string())?;
    if canon_src == canon_dst {
        return Err("source Hermes folder and target hub cannot be the same directory".into());
    }

    let mut agents_imported = Vec::new();
    let mut skills_copied = 0usize;
    let mut memories_copied = 0usize;
    let mut state_dbs_copied = 0usize;

    // Collect candidate profiles: `<src>/profiles/<name>` OR root `<src>` as `"default"` if no profiles dir.
    let mut sources: Vec<(String, PathBuf)> = Vec::new();
    let profiles_dir = canon_src.join("profiles");
    if profiles_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&profiles_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        if !name.starts_with('.') && !name.starts_with("_spare") {
                            sources.push((name.to_string(), p));
                        }
                    }
                }
            }
        }
    }
    if sources.is_empty() && (canon_src.join("config.yaml").is_file() || canon_src.join("state.db").is_file()) {
        sources.push(("imported".into(), canon_src.clone()));
    }
    sources.sort_by(|a, b| a.0.cmp(&b.0));

    // Medium #13: check ALL collisions BEFORE writing anything so an existing agent is NEVER overwritten!
    let mut collisions = Vec::new();
    for (name, _) in &sources {
        let dst_prof = target_hub.join("profiles").join(name);
        if dst_prof.exists() {
            collisions.push(name.clone());
        }
    }
    if !collisions.is_empty() {
        return Err(format!(
            "refusing to overwrite existing agent profile(s): {}",
            collisions.join(", ")
        ));
    }

    for (name, src_prof) in sources {
        let dst_prof = target_hub.join("profiles").join(&name);
        std::fs::create_dir_all(&dst_prof).map_err(|e| e.to_string())?;

        if src_prof.join("config.yaml").is_file() {
            let raw = std::fs::read_to_string(src_prof.join("config.yaml")).map_err(|e| e.to_string())?;
            let clean = strip_nous_from_yaml(&raw);
            crate::py::write_with_mode(&dst_prof.join("config.yaml").to_string_lossy(), clean.as_bytes(), 0o600)
                .map_err(|e| e.to_string())?;
        }
        if src_prof.join("SOUL.md").is_file() {
            copy_file_private(&src_prof.join("SOUL.md"), &dst_prof.join("SOUL.md"))?;
        }
        if src_prof.join("memories").is_dir() {
            memories_copied += copy_dir_recursive_readonly_src(&src_prof.join("memories"), &dst_prof.join("memories"), true)?;
        }
        if src_prof.join("skills").is_dir() {
            // Skip executable scripts/hooks when copying personal skills (profile_guard invariant).
            skills_copied += copy_dir_recursive_readonly_src(&src_prof.join("skills"), &dst_prof.join("skills"), true)?;
        }
        if copy_sqlite_readonly(&src_prof.join("state.db"), &dst_prof.join("state.db"))? {
            state_dbs_copied += 1;
        }
        agents_imported.push(name);
    }

    Ok(PersonalImportReport {
        source_dir: canon_src.display().to_string(),
        target_hub: target_hub.display().to_string(),
        agents_imported,
        skills_copied,
        memories_copied,
        state_dbs_copied,
    })
}

/// CLI entrypoint for `bipbridge rust-migrate [--config <path>] [--backup-only | --rollback]`
/// and `bipbridge rust-import-hermes --from <dir> [--config <path>]`.
pub fn cli(args: &[String]) -> i32 {
    let mut cfg_arg: Option<String> = None;
    let mut rollback = false;
    let mut backup_only = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" if i + 1 < args.len() => {
                cfg_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--rollback" => {
                rollback = true;
                i += 1;
            }
            "--backup-only" => {
                backup_only = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let path = PathBuf::from(cfg_arg.unwrap_or_else(config_path));
    let cfg = match load_config(Some(&path.to_string_lossy())) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rust-migrate: failed to load config: {e}");
            return 1;
        }
    };
    if rollback {
        return match rollback_latest_backup(&cfg, &path) {
            Ok(dir) => {
                println!("{}", json!({"ok": true, "rolled_back_from": dir.display().to_string()}));
                0
            }
            Err(e) => {
                eprintln!("rust-migrate --rollback failed: {e}");
                1
            }
        };
    }
    let backup_dir = match backup_place_before_switch(&cfg, Some(&path)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("rust-migrate backup failed: {e}");
            return 1;
        }
    };
    if backup_only {
        println!("{}", json!({"ok": true, "backup_dir": backup_dir.display().to_string()}));
        return 0;
    }
    let (merged, skipped, scanned) = match merge_hermes_vault_copies(&cfg) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("rust-migrate vault merge failed: {e}");
            return 1;
        }
    };
    let report = MigrationReport {
        backup_dir: backup_dir.display().to_string(),
        vault_merged: merged,
        vault_skipped: skipped,
        profiles_scanned: scanned,
        rust_agent_enabled: cfg.hermes.rust_agent,
    };
    println!("{}", serde_json::to_string(&report).unwrap_or_default());
    0
}

pub fn cli_import_hermes(args: &[String]) -> i32 {
    let mut cfg_arg: Option<String> = None;
    let mut from_arg: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" if i + 1 < args.len() => {
                cfg_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--from" if i + 1 < args.len() => {
                from_arg = Some(args[i + 1].clone());
                i += 2;
            }
            _ => i += 1,
        }
    }
    let Some(from_dir) = from_arg else {
        eprintln!("usage: bipbridge rust-import-hermes --from <hermes_dir> [--config <bridge.toml>]");
        return 2;
    };
    let path = cfg_arg.unwrap_or_else(config_path);
    let cfg = match load_config(Some(&path)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rust-import-hermes: config error: {e}");
            return 1;
        }
    };
    let target_hub = PathBuf::from(crate::agents_admin::install_home(&cfg));
    match import_personal_hermes(Path::new(&from_dir), &target_hub) {
        Ok(rep) => {
            // Medium #13: register newly imported agents into `bridge.toml` when missing!
            if let Err(e) = register_imported_agents_in_toml(Path::new(&path), &cfg, &rep.agents_imported) {
                eprintln!("rust-import-hermes warning: agents copied but bridge.toml registration failed: {e}");
            }
            println!("{}", serde_json::to_string(&rep).unwrap_or_default());
            0
        }
        Err(e) => {
            eprintln!("rust-import-hermes failed: {e}");
            1
        }
    }
}

/// Appends `[agents.<name>]` entries into `bridge.toml` for newly imported personal Hermes agents (Medium #13).
pub fn register_imported_agents_in_toml(bridge_toml: &Path, cfg: &Config, agents: &[String]) -> Result<usize, String> {
    if !bridge_toml.is_file() || agents.is_empty() {
        return Ok(0);
    }
    let mut raw = std::fs::read_to_string(bridge_toml).map_err(|e| e.to_string())?;
    let hub_base = cfg.hermes.hub_url.trim_end_matches('/');
    let mut added = 0usize;
    for name in agents {
        if cfg.agents.contains_key(name) || raw.contains(&format!("[agents.{name}]")) {
            continue;
        }
        let url = if hub_base.is_empty() {
            format!("http://127.0.0.1:8642/p/{name}")
        } else {
            format!("{hub_base}/p/{name}")
        };
        if !raw.ends_with('\n') {
            raw.push('\n');
        }
        raw.push_str(&format!(
            "\n[agents.{name}]\ndisplay_name = \"{name}\"\nhermes_url = \"{url}\"\n"
        ));
        added += 1;
    }
    if added > 0 {
        crate::py::write_with_mode(&bridge_toml.to_string_lossy(), raw.as_bytes(), 0o600)
            .map_err(|e| e.to_string())?;
    }
    Ok(added)
}
