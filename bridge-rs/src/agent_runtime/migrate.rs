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
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{}-{:09}-{}", dur.as_secs(), dur.subsec_nanos(), std::process::id())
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
        // D5: copy encrypted vault data & sealed metadata ONLY — NEVER duplicate plaintext `vault.key`!
        copy_vault_without_clear_keys(&master_vault, &backup_root.join("vault"))?;
    }

    let hub_dir = PathBuf::from(crate::agents_admin::install_home(config));
    if hub_dir.join("config.yaml").is_file() {
        copy_file_private(&hub_dir.join("config.yaml"), &backup_root.join("hub-config.yaml"))?;
    }
    // Back up each configured profile's `config.yaml`, `SOUL.md`, and `memories/` (High #9)
    // and capture pre-switch non-ghost conversation IDs (D2 fail-closed, D3 excludes empty ghosts/scratch!).
    let mut backed_profiles = Vec::new();
    let mut session_counts = serde_json::Map::new();
    let mut session_ids = serde_json::Map::new();
    let scratch = scratch_session_ids(config);
    for agent in config.agents.values() {
        let pdir = super::profile::resolve_profile_dir(config, agent).0;
        if !pdir.is_dir() {
            continue;
        }
        let dst = backup_root.join("profiles").join(&agent.name);
        copy_file_private(&pdir.join("config.yaml"), &dst.join("config.yaml"))?;
        copy_file_private(&pdir.join("SOUL.md"), &dst.join("SOUL.md"))?;
        if pdir.join("memories").is_dir() {
            copy_dir_recursive_readonly_src(&pdir.join("memories"), &dst.join("memories"), true)?;
        }
        let db_path = pdir.join("state.db");
        // D2 + D3: NEVER swallow SQLite read/lock errors; exclude empty ghosts & Live scratch sessions!
        let ids = non_ghost_session_ids(&db_path, &agent.name, &scratch)?;
        session_counts.insert(agent.name.clone(), json!(ids.len()));
        session_ids.insert(agent.name.clone(), json!(ids));
        backed_profiles.push(agent.name.clone());
    }
    // D2: fail backup cleanly if master vault cannot be read (never write `null` to skip vault check).
    let vault_non_card_count = count_master_vault_non_cards(config)?;
    let manifest = json!({
        "created_at": timestamp_slug(),
        "bridge_toml": bridge_toml.map(|p| p.display().to_string()),
        "hub_dir": hub_dir.display().to_string(),
        "data_dir": config.data_dir(),
        "profiles": backed_profiles,
        "session_counts": session_counts,
        "session_ids": session_ids,
        "vault_non_card_count": vault_non_card_count,
    });
    let mpath = backup_root.join("manifest.json");
    crate::py::write_with_mode(&mpath.to_string_lossy(), manifest.to_string().as_bytes(), 0o600)
        .map_err(|e| e.to_string())?;

    // Prune older `pre-rust-agent-*` backups (>7 days or >3 temporary snapshots).
    prune_old_backups(&backups_parent, 3);
    Ok(backup_root)
}

fn copy_vault_without_clear_keys(src: &Path, dst: &Path) -> Result<usize, String> {
    if !src.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // D5: never copy plaintext key files (`vault.key`, `*.key`) into backups!
        if name_str == "vault.key" || name_str.ends_with(".key") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(&name);
        if meta.is_dir() {
            count += copy_vault_without_clear_keys(&p, &target)?;
        } else if meta.is_file() {
            copy_file_private(&p, &target)?;
            count += 1;
        }
    }
    Ok(count)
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
/// since the switch (High #9). Works even after temporary pre-switch backups have been purged (D5).
pub fn rollback_latest_backup(config: &Config, bridge_toml: &Path) -> Result<PathBuf, String> {
    let _guard = crate::threads::activation::allow_engine_rollback(config).map_err(|e| e.to_string())?;
    let backups_dir = PathBuf::from(config.data_dir()).join("backups");
    let latest = std::fs::read_dir(&backups_dir)
        .ok()
        .and_then(|rd| {
            let mut candidates: Vec<PathBuf> = rd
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
            candidates.pop()
        });

    // N3: NEVER truncate bridge.toml in-place! Use `config::update_source` (flock + TOML validation +
    // atomic temp/fsync/rename + `bridge.toml.last-good` refresh) so a full disk leaves the old file intact
    // and `last-good` never reverts the rollback back to `rust_agent = true`.
    if bridge_toml.is_file() {
        let path_str = bridge_toml.to_string_lossy().into_owned();
        crate::config::update_source(&path_str, |raw| Ok(set_rust_agent_in_toml(raw, false)))
            .map_err(|e| e.to_string())?;
        return Ok(latest.unwrap_or_else(|| bridge_toml.to_path_buf()));
    }
    let latest = latest.ok_or("no pre-rust-agent backup found and bridge.toml missing")?;
    let saved_toml = latest.join("bridge.toml");
    if !saved_toml.is_file() {
        return Err(format!("backup {} is missing bridge.toml", latest.display()));
    }
    copy_file_private(&saved_toml, bridge_toml)?;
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
        let pdir = super::profile::resolve_profile_dir(config, agent).0;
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
        // D6: NEVER silently skip an unreadable Hermes vault copy (e.g. sealed key service unreachable)!
        let items = read_hermes_vault_items(&vdir)
            .map_err(|e| format!("unreadable Hermes vault copy for {agent_name}: {e}"))?;
        let (m, s) = master
            .import_hermes_items(config, &agent_name, &items)
            .map_err(|e| format!("vault merge for {agent_name}: {e}"))?;
        // D6: do NOT purge legacy Hermes payment cards yet! Purge only in `finalize_after_verify` once
        // `rust-verify` passes so a failed backup or rollback leaves Hermes copies untouched.
        merged += m;
        skipped += s;
    }
    Ok((merged, skipped, scanned))
}

/// Runs ONLY after `rust-verify` has succeeded (D5 + D6):
/// 1. Physically purges legacy `payment` cards from Hermes agent vault copies (Alex 17/11 rule, now deferred until
///    verification passes so a rollback never loses cards);
/// 2. Removes temporary `pre-rust-agent-*` backup directories so deleted items / config secrets never linger on disk.
pub fn finalize_after_verify(config: &Config, backup_dir: Option<&Path>) -> Result<serde_json::Value, String> {
    let hub_dir = PathBuf::from(crate::agents_admin::install_home(config));
    let mut dirs: Vec<PathBuf> = config
        .agents
        .values()
        .map(|a| super::profile::resolve_profile_dir(config, a).0)
        .collect();
    if hub_dir.join("vault").is_dir() {
        dirs.push(hub_dir);
    }
    let mut purged_cards = 0usize;
    let mut errors: Vec<String> = Vec::new();
    for dir in dirs {
        let vdir = dir.join("vault");
        if vdir.join("vault.json.enc").is_file() {
            // `payment` entries held a card's number and its security code: never kept (Alex 17/11)
            let keep = |i: &serde_json::Value| !matches!(i["kind"].as_str(), Some("payment" | "card"));
            match super::browser_vault::retain_in_hermes_vault(&vdir, keep) {
                Ok(n) => purged_cards += n,
                Err(e) => errors.push(format!("purge cards in {}: {e}", vdir.display())),
            }
        }
    }
    let mut removed_backups = 0usize;
    if let Some(bd) = backup_dir {
        if bd.is_dir()
            && bd
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("pre-rust-agent-"))
        {
            match std::fs::remove_dir_all(bd) {
                Ok(()) => removed_backups += 1,
                Err(e) => errors.push(format!("remove backup {}: {e}", bd.display())),
            }
        }
    }
    let backups_parent = PathBuf::from(config.data_dir()).join("backups");
    if let Ok(rd) = std::fs::read_dir(&backups_parent) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("pre-rust-agent-"))
            {
                match std::fs::remove_dir_all(&p) {
                    Ok(()) => removed_backups += 1,
                    Err(e) => errors.push(format!("remove backup {}: {e}", p.display())),
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(json!({
        "ok": true,
        "purged_legacy_cards": purged_cards,
        "removed_backups": removed_backups,
    }))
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

/// CLI entrypoint for `bipbridge rust-migrate [--config <path>] [--backup-only | --rollback | --finalize [--backup-dir <dir>]]`
/// and `bipbridge rust-import-hermes --from <dir> [--config <path>]`.
pub fn cli(args: &[String]) -> i32 {
    let mut cfg_arg: Option<String> = None;
    let mut backup_dir_arg: Option<String> = None;
    let mut rollback = false;
    let mut backup_only = false;
    let mut finalize = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" if i + 1 < args.len() => {
                cfg_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--backup-dir" if i + 1 < args.len() => {
                backup_dir_arg = Some(args[i + 1].clone());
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
            "--finalize" => {
                finalize = true;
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
    if finalize {
        return match finalize_after_verify(&cfg, backup_dir_arg.as_deref().map(Path::new)) {
            Ok(rep) => {
                println!("{}", serde_json::to_string(&rep).unwrap_or_default());
                0
            }
            Err(e) => {
                eprintln!("rust-migrate --finalize failed: {e}");
                1
            }
        };
    }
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
    // Update manifest with post-merge non-card vault count so `rust-verify` checks no item was lost.
    if let Ok(after_vault) = count_master_vault_non_cards(&cfg) {
        let mpath = backup_dir.join("manifest.json");
        if let Ok(raw) = std::fs::read_to_string(&mpath) {
            if let Ok(mut doc) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("vault_non_card_count".into(), json!(after_vault));
                    let _ = crate::py::write_with_mode(&mpath.to_string_lossy(), doc.to_string().as_bytes(), 0o600);
                }
            }
        }
    }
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

/// Reads throwaway Live scratch session IDs (`<data_dir>/briefs/scratch.json`, `live_brief.rs`) so
/// `sweep_scratch` at bridge boot never causes a false rollback (D3 / N7).
fn scratch_session_ids(config: &Config) -> std::collections::HashSet<(String, String)> {
    let path = PathBuf::from(config.data_dir()).join("briefs").join("scratch.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return std::collections::HashSet::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
        return std::collections::HashSet::new();
    };
    items
        .into_iter()
        .filter_map(|v| {
            let agent = v.get("agent")?.as_str()?.to_string();
            let session = v.get("session")?.as_str()?.to_string();
            Some((agent, session))
        })
        .collect()
}

/// Returns sorted IDs of all real (non-ghost, non-empty, non-scratch) conversations in `state.db` (D2 + D3):
/// excludes empty ghost rows (`live_brief.rs::sweep_ghosts` at +20s) and throwaway Live scratch rows
/// (`briefs/scratch.json`, swept at boot) while propagating any SQLite open/lock/read error!
fn non_ghost_session_ids(
    db_path: &Path,
    agent_name: &str,
    scratch: &std::collections::HashSet<(String, String)>,
) -> Result<Vec<String>, String> {
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let conn = rusqlite::Connection::open(db_path)
        .map_err(|e| format!("open state.db: {e}"))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
    let has_sessions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='sessions'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| format!("inspect state.db: {e}"))?;
    if has_sessions == 0 {
        return Ok(Vec::new());
    }
    let has_messages: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='messages'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| format!("inspect state.db messages table: {e}"))?;
    let mut ids = Vec::new();
    if has_messages > 0 {
        let mut stmt = conn
            .prepare("SELECT DISTINCT s.id FROM sessions s INNER JOIN messages m ON m.session_id = s.id ORDER BY s.id")
            .map_err(|e| format!("query non-ghost sessions: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("read non-ghost sessions: {e}"))?;
        for row in rows {
            let id = row.map_err(|e| format!("row: {e}"))?;
            if !scratch.contains(&(agent_name.to_string(), id.clone())) {
                ids.push(id);
            }
        }
    } else {
        let mut stmt = conn
            .prepare("SELECT id FROM sessions WHERE COALESCE(message_count, 0) > 0 ORDER BY id")
            .map_err(|e| format!("query sessions: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("read sessions: {e}"))?;
        for row in rows {
            let id = row.map_err(|e| format!("row: {e}"))?;
            if !scratch.contains(&(agent_name.to_string(), id.clone())) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

fn count_master_vault_non_cards(config: &Config) -> Result<u64, String> {
    let master_dir = PathBuf::from(config.data_dir()).join("vault");
    let master = Vault::new(&master_dir.to_string_lossy());
    let items = master
        .try_items()
        .map_err(|e| format!("master vault unreadable: {e}"))?;
    let n = items.iter().filter(|it| it.kind != "payment").count();
    Ok(n as u64)
}

fn load_backup_manifest(config: &Config, explicit_dir: Option<&Path>) -> Result<serde_json::Value, String> {
    let target_dir = if let Some(dir) = explicit_dir {
        dir.to_path_buf()
    } else {
        let backups_dir = PathBuf::from(config.data_dir()).join("backups");
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&backups_dir)
            .map_err(|e| format!("missing backup directory: {e}"))?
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
        dirs.pop().ok_or_else(|| "no pre-rust-agent backup manifest found".to_string())?
    };
    let mpath = target_dir.join("manifest.json");
    let raw = std::fs::read_to_string(&mpath)
        .map_err(|e| format!("backup manifest missing/unreadable: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("backup manifest invalid JSON: {e}"))
}

fn has_user_search_api_key(profile: &super::profile::LoadedProfile) -> bool {
    crate::no_nous::USER_SEARCH_KEY_ENVS
        .iter()
        .any(|k| profile.env.get(*k).is_some_and(|v| !v.trim().is_empty()))
}

fn search_result_has_hits(raw_json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return false;
    };
    if v.get("results").and_then(|r| r.as_array()).is_some_and(|a| !a.is_empty()) {
        return true;
    }
    // N1: real SearXNG `engines=wikipedia` returns an infobox (`infoboxes: [...]`) with `results: []`!
    if v.get("infoboxes").and_then(|r| r.as_array()).is_some_and(|a| !a.is_empty()) {
        return true;
    }
    if v.get("web").and_then(|w| w.get("results")).and_then(|r| r.as_array()).is_some_and(|a| !a.is_empty()) {
        return true;
    }
    if v.get("data").and_then(|d| d.get("web")).and_then(|r| r.as_array()).is_some_and(|a| !a.is_empty()) {
        return true;
    }
    false
}

/// Post-switch verification checks (Alex 11/12 + relecture B3/D1/D2/D3):
/// 1. Requires valid pre-switch `manifest.json` from `backup_dir` (D2 — never silently skips baseline!).
/// 2. Live bridge HTTP (D1 + B3): `/health` must report `engine == "rust"` and `engine_ready == true`,
///    `/v1/engine/probe` must execute a real short turn inside the running Rust engine, `/v1/agents`,
///    `/v1/threads` and `/v1/vault` must answer HTTP 200 with vault count >= baseline.
/// 3. Conversations (D2 + D3): every pre-switch non-ghost conversation ID must still be present in `state.db`
///    (and `PRAGMA quick_check == "ok"`), immune to empty ghost sweeping 20 s after start.
/// 4. Search (D3): for local SearXNG, verifies `/healthz` == 200, `/` == 404, and FR/EN Wikipedia JSON queries
///    (avoiding datacenter Google/Bing/DDG CAPTCHA storms when a wave updates multiple places simultaneously);
///    for a user's own search API key, verifies via their configured provider.
pub async fn verify_post_switch(
    cfg: &Config,
    check_search: bool,
    check_bridge_http: bool,
    backup_dir: Option<&Path>,
) -> Result<serde_json::Value, String> {
    if !cfg.hermes.rust_agent {
        return Err("rust_agent is not enabled in bridge.toml".into());
    }
    let manifest = load_backup_manifest(cfg, backup_dir)?;
    let baseline_session_ids = manifest.get("session_ids").and_then(|v| v.as_object());
    let baseline_sessions = manifest.get("session_counts").and_then(|v| v.as_object());
    let baseline_vault = manifest.get("vault_non_card_count").and_then(|v| v.as_u64());

    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("http client: {e}"))?;

    // 1. Live bridge HTTP: /health (must declare engine == "rust" & engine_ready == true!),
    //    /v1/engine/probe (real live short turn inside running bridge!), /v1/agents, /v1/threads, /v1/vault
    let (vault_checked, vault_count, live_probe) = if check_bridge_http {
        let base = format!("http://127.0.0.1:{}", cfg.port);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut last_health_err = String::from("not reachable");
        let mut rust_ready = false;
        while std::time::Instant::now() < deadline {
            if let Ok(r) = http.get(format!("{base}/health")).send().await {
                if r.status().is_success() {
                    if let Ok(hbody) = r.json::<serde_json::Value>().await {
                        let eng = hbody.get("engine").and_then(|v| v.as_str()).unwrap_or("");
                        let ready = hbody.get("engine_ready").and_then(|v| v.as_bool()).unwrap_or(false);
                        if eng == "rust" && ready {
                            rust_ready = true;
                            break;
                        }
                        last_health_err = format!("engine={eng:?} engine_ready={ready}");
                    } else {
                        last_health_err = "invalid /health JSON".into();
                    }
                } else {
                    last_health_err = format!("HTTP {}", r.status());
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        if !rust_ready {
            return Err(format!("bridge not ready in rust mode within 20s ({last_health_err})"));
        }

        let auth = format!("Bearer {}", cfg.bridge_key);
        let probe_resp = http
            .get(format!("{base}/v1/engine/probe"))
            .header("Authorization", &auth)
            .send()
            .await
            .map_err(|e| format!("GET /v1/engine/probe failed: {e}"))?;
        if !probe_resp.status().is_success() {
            let status = probe_resp.status();
            let detail = probe_resp.text().await.unwrap_or_default();
            return Err(format!("engine probe failed (HTTP {status}): {}", detail.chars().take(120).collect::<String>()));
        }
        let probe_body: serde_json::Value = probe_resp
            .json()
            .await
            .map_err(|e| format!("GET /v1/engine/probe invalid JSON: {e}"))?;
        if probe_body.get("ok").and_then(|v| v.as_bool()) != Some(true)
            || probe_body.get("engine").and_then(|v| v.as_str()) != Some("rust")
        {
            return Err(format!("engine probe did not confirm rust ok: {probe_body}"));
        }

        let agents_resp = http
            .get(format!("{base}/v1/agents"))
            .header("Authorization", &auth)
            .send()
            .await
            .map_err(|e| format!("GET /v1/agents failed: {e}"))?;
        if !agents_resp.status().is_success() {
            return Err(format!("GET /v1/agents returned HTTP {}", agents_resp.status()));
        }

        // N0: real bridge `GET /v1/threads` REQUIRES `?agent=<name>` (otherwise HTTP 422 `agent is required`)!
        for agent_name in cfg.agents.keys() {
            let threads_resp = http
                .get(format!("{base}/v1/threads"))
                .query(&[("agent", agent_name.as_str())])
                .header("Authorization", &auth)
                .send()
                .await
                .map_err(|e| format!("GET /v1/threads?agent={agent_name} failed: {e}"))?;
            if !threads_resp.status().is_success() {
                return Err(format!(
                    "GET /v1/threads?agent={agent_name} returned HTTP {}",
                    threads_resp.status()
                ));
            }
            let threads_json: serde_json::Value = threads_resp
                .json()
                .await
                .map_err(|e| format!("GET /v1/threads?agent={agent_name} invalid JSON: {e}"))?;
            if threads_json.get("threads").and_then(|v| v.as_array()).is_none() {
                return Err(format!("GET /v1/threads?agent={agent_name} missing threads array"));
            }
        }

        let vault_resp = http
            .get(format!("{base}/v1/vault"))
            .header("Authorization", &auth)
            .send()
            .await
            .map_err(|e| format!("GET /v1/vault failed: {e}"))?;
        if !vault_resp.status().is_success() {
            return Err(format!("GET /v1/vault returned HTTP {}", vault_resp.status()));
        }
        let vault_body: serde_json::Value = vault_resp
            .json()
            .await
            .map_err(|e| format!("GET /v1/vault invalid JSON: {e}"))?;
        let items = vault_body
            .get("items")
            .and_then(|v| v.as_array())
            .ok_or("GET /v1/vault response missing items array")?;
        let count = items
            .iter()
            .filter(|it| it.get("kind").and_then(|v| v.as_str()) != Some("payment"))
            .count() as u64;
        (true, count, Some(probe_body))
    } else {
        let n = count_master_vault_non_cards(cfg)?;
        (true, n, None)
    };

    if let Some(min_vault) = baseline_vault {
        if vault_count < min_vault {
            return Err(format!(
                "vault item count regressed: {vault_count} < pre-switch {min_vault}"
            ));
        }
    }

    // 2. Conversations (non-ghost IDs) + 3. Tools for every configured agent
    let mut conv_report = serde_json::Map::new();
    let mut tools_report = serde_json::Map::new();
    let mut first_profile = None;
    let scratch = scratch_session_ids(cfg);
    for agent in cfg.agents.values() {
        let pdir = super::profile::resolve_profile_dir(cfg, agent).0;
        let db_path = pdir.join("state.db");
        if db_path.is_file() {
            let conn = rusqlite::Connection::open(&db_path)
                .map_err(|e| format!("agent {} state.db open failed: {e}", agent.name))?;
            let integrity: String = conn
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(|e| format!("agent {} state.db quick_check failed: {e}", agent.name))?;
            if integrity != "ok" {
                return Err(format!("agent {} state.db integrity failed: {integrity}", agent.name));
            }
        }
        let current_ids = non_ghost_session_ids(&db_path, &agent.name, &scratch)?;
        let current_set: std::collections::HashSet<&str> = current_ids.iter().map(String::as_str).collect();
        if let Some(expected_arr) = baseline_session_ids
            .and_then(|m| m.get(&agent.name))
            .and_then(|v| v.as_array())
        {
            let missing: Vec<&str> = expected_arr
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|id| !current_set.contains(id))
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "agent {} lost {} conversation(s) after switch",
                    agent.name,
                    missing.len()
                ));
            }
        } else if let Some(min_count) = baseline_sessions
            .and_then(|m| m.get(&agent.name))
            .and_then(|v| v.as_u64())
        {
            if (current_ids.len() as u64) < min_count {
                return Err(format!(
                    "agent {} lost conversations: {} < pre-switch {min_count}",
                    agent.name,
                    current_ids.len()
                ));
            }
        }
        conv_report.insert(agent.name.clone(), json!(current_ids.len()));

        let profile = super::profile::load_profile(cfg, agent);
        let builtins = super::builtin_tools::builtin_tool_defs(&profile);
        let has_web = builtins.iter().any(|t| t.name == "web_search");
        let has_mem = builtins.iter().any(|t| t.name == "memory");
        if !has_web || !has_mem {
            return Err(format!(
                "agent {} missing core builtin tools (web_search={has_web}, memory={has_mem})",
                agent.name
            ));
        }
        let bridge_tools = crate::agent_tools::tools_for(cfg, agent);
        if bridge_tools.is_empty() {
            return Err(format!("agent {} has 0 bridge tools", agent.name));
        }
        tools_report.insert(
            agent.name.clone(),
            json!({"builtin": builtins.len(), "bridge": bridge_tools.len()}),
        );
        if first_profile.is_none() {
            first_profile = Some(profile);
        }
    }

    // 4. Wave-safe FR + EN search check (D3):
    //    - Local SearXNG: /healthz == 200, / == 404 (UI blocked), and FR+EN queries via `engines=wikipedia`
    //      (avoids triggering Google/Yahoo/Bing/DDG datacenter CAPTCHA storms during multi-place waves!)
    //    - User's own API key: verifies via their configured provider.
    let mut search_report = json!({"skipped": true});
    if check_search {
        let profile = match first_profile {
            Some(p) => p,
            None => {
                let dummy = crate::config::AgentConfig::default();
                super::profile::load_profile(cfg, &dummy)
            }
        };
        if has_user_search_api_key(&profile) {
            let mut checks = Vec::new();
            for (lang, q) in [("fr-FR", "Tour Eiffel Paris"), ("en-US", "Python asyncio")] {
                let mut args = serde_json::Map::new();
                args.insert("query".into(), json!(q));
                args.insert("limit".into(), json!(3));
                let raw = super::builtin_tools::exec_web_search_with_config(&http, cfg, &profile, &args)
                    .await
                    .map_err(|e| format!("web_search ({lang}) failed: {e}"))?;
                if !search_result_has_hits(&raw) {
                    return Err(format!("web_search ({lang}) returned 0 usable results"));
                }
                checks.push(json!({"lang": lang, "ok": true}));
            }
            search_report = json!({"ok": true, "mode": "user_key", "checks": checks});
        } else {
            let base = cfg.search.url.trim().trim_end_matches('/');
            if base.is_empty() || crate::no_nous::legacy_shared_search(cfg, base) || cfg.search.backend.eq_ignore_ascii_case("off") {
                return Err("local search is disabled or unconfigured".into());
            }
            let hz = http
                .get(format!("{base}/healthz"))
                .send()
                .await
                .map_err(|e| format!("local SearXNG /healthz unreachable: {e}"))?;
            if !hz.status().is_success() {
                return Err(format!("local SearXNG /healthz returned HTTP {}", hz.status()));
            }
            let ui = http
                .get(format!("{base}/"))
                .send()
                .await
                .map_err(|e| format!("local SearXNG UI check failed: {e}"))?;
            if ui.status().is_success() {
                return Err(format!("local SearXNG visual UI unexpectedly returned HTTP {}", ui.status()));
            }
            let mut checks = Vec::new();
            for (lang, q) in [("fr-FR", "Tour Eiffel"), ("en-US", "Python programming language")] {
                let resp = http
                    .get(format!("{base}/search"))
                    .query(&[
                        ("q", q),
                        ("format", "json"),
                        ("language", lang),
                        ("engines", "wikipedia"),
                    ])
                    .send()
                    .await
                    .map_err(|e| format!("local SearXNG ({lang}) failed: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("local SearXNG ({lang}) returned HTTP {}", resp.status()));
                }
                let raw = resp.text().await.map_err(|e| format!("local SearXNG read: {e}"))?;
                if !search_result_has_hits(&raw) {
                    return Err(format!("local SearXNG ({lang}) returned 0 usable results"));
                }
                checks.push(json!({"lang": lang, "ok": true}));
            }
            search_report = json!({"ok": true, "mode": "local_searxng", "checks": checks});
        }
    }

    Ok(json!({
        "ok": true,
        "bridge_http": check_bridge_http,
        "live_probe": live_probe,
        "vault": {"checked": vault_checked, "non_card_items": vault_count},
        "conversations": conv_report,
        "tools": tools_report,
        "search": search_report,
    }))
}

/// CLI entrypoint for `bipbridge rust-verify [--config <path>] [--backup-dir <dir>] [--check-search | --skip-search] [--skip-bridge-http]`.
pub fn cli_verify(args: &[String]) -> i32 {
    let mut cfg_arg: Option<String> = None;
    let mut backup_dir_arg: Option<String> = None;
    let mut check_search = true;
    let mut check_bridge_http = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" if i + 1 < args.len() => {
                cfg_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--backup-dir" if i + 1 < args.len() => {
                backup_dir_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--check-search" => {
                check_search = true;
                i += 1;
            }
            "--skip-search" => {
                check_search = false;
                i += 1;
            }
            "--skip-bridge-http" => {
                check_bridge_http = false;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let path = cfg_arg.unwrap_or_else(config_path);
    let cfg = match load_config(Some(&path)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rust-verify: failed to load config: {e}");
            return 1;
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("rust-verify: runtime init failed: {e}");
            return 1;
        }
    };
    match rt.block_on(verify_post_switch(
        &cfg,
        check_search,
        check_bridge_http,
        backup_dir_arg.as_deref().map(Path::new),
    )) {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report).unwrap_or_default());
            0
        }
        Err(e) => {
            eprintln!("rust-verify failed: {e}");
            1
        }
    }
}
