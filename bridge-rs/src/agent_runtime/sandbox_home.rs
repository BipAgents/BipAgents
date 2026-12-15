//! A managed container's /root is the private home Hermes already mounted, never
//! the agent profile itself. Keep /workspace separate. No import or merge, so
//! DB sidecars, permissions and files written after migration stay together.
use super::profile::{resolve_profile_dir, LoadedProfile};
use crate::{beneath::Dir, config::Config};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(super) struct Home {
    pub path: PathBuf,
    pub identity: String,
}

fn private_dir(parent: &Dir, name: &str) -> io::Result<Dir> {
    let dir = match parent.sub_one(name.as_ref()) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            parent.mkdir(name.as_ref(), 0o700)?;
            parent.sub_one(name.as_ref())?
        }
        other => other?,
    };
    if dir.stat_self()?.uid != unsafe { libc::geteuid() } {
        return Err(io::Error::other("foreign sandbox directory"));
    }
    Ok(dir)
}

fn task_matches(task: &str, prefix: &str) -> bool {
    task == prefix
        || task
            .strip_prefix(prefix)
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(|hash| hash.len() == 12 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
}

pub(super) fn prepare(config: &Config, p: &LoadedProfile) -> io::Result<Option<Home>> {
    if !(config.cloud || crate::handover::on_offer())
        || p.coexist_hermes
        || crate::agent_restart::existing_hermes(config)
    {
        return Ok(None);
    }
    let profile = &p.profile_dir;
    let name = &p.hermes_profile_name;
    let expected =
        if profile == &p.hub_dir { p.hub_dir.clone() } else { p.hub_dir.join("profiles").join(&p.agent_name) };
    if profile != &expected
        || !profile.is_absolute()
        || profile.to_str().is_none_or(|s| s.contains(':'))
        || name.is_empty()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(io::Error::other("unexpected managed profile"));
    }
    if config.agents.values().any(|a| a.name != p.agent_name && resolve_profile_dir(config, a).0 == *profile) {
        return Err(io::Error::other("shared agent profile"));
    }
    // shares::set_holder_arg adds one read-only /lecture holder. Only the exact
    // argument for this place and agent is trusted, never a prefix or a mode override.
    let holder = crate::shares::holder_arg(config, &p.agent_name);
    let mut have_holder = false;
    if p.terminal.docker_volumes.iter().any(|spec| {
        let target = spec.split(':').nth(1).unwrap_or(spec);
        let path = Path::new(target);
        path == Path::new("/")
            || path.starts_with("/root")
            || path.components().any(|c| c == std::path::Component::ParentDir)
    }) || p.terminal.docker_extra_args.iter().any(|arg| {
        if arg == &holder {
            return std::mem::replace(&mut have_holder, true);
        }
        arg.starts_with("--mount") || arg.starts_with("--volume") || arg.starts_with("-v") || arg.contains("/root")
    }) {
        return Err(io::Error::other("conflicting sandbox home mount"));
    }
    let parent = Dir::open_exact(profile)?;
    let docker = private_dir(&private_dir(&parent, "sandboxes")?, "docker")?;
    let prefix = format!("profile_{name}");
    let entries = docker.entries()?;
    let mut tasks = entries.keys().filter_map(|s| s.to_str()).filter(|s| task_matches(s, &prefix));
    let task = tasks.next().unwrap_or(&prefix);
    if tasks.next().is_some() {
        return Err(io::Error::other("multiple sandbox homes for this agent"));
    }
    let home = private_dir(&private_dir(&docker, task)?, "home")?;
    let path = profile.join("sandboxes/docker").join(task).join("home");
    if home.real_path()? != path {
        return Err(io::Error::other("sandbox home changed"));
    }
    let overlaps = |other: &Path| {
        let real = other.canonicalize().unwrap_or_else(|_| other.to_owned());
        path.starts_with(&real) || real.starts_with(&path)
    };
    if overlaps(&p.terminal.cwd)
        || p.read_only_paths.iter().any(|r| overlaps(r))
        || super::sandbox_exec::shared_folder_mounts(p).iter().any(|(r, _)| overlaps(r))
    {
        return Err(io::Error::other("sandbox home overlaps another mount"));
    }
    let st = home.stat_self()?;
    Ok(Some(Home { path, identity: format!("{}-{}", st.dev, st.ino) }))
}

impl Home {
    pub fn mount(&self, selinux: bool) -> io::Result<String> {
        let home = Dir::open_exact(&self.path)?;
        let st = home.stat_self()?;
        if format!("{}-{}", st.dev, st.ino) != self.identity {
            return Err(io::Error::other("sandbox home changed"));
        }
        // The separate, read-only skills mount must never hide an existing
        // directory's contents or resolve through a symlink.
        match home.sub(Path::new(".hermes/skills")) {
            Ok(dir) if !dir.entries()?.is_empty() => return Err(io::Error::other("skills mount would hide files")),
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        super::sandbox_exec::check_workspace_tree(&self.path)?;
        let options = if selinux { "rw,Z" } else { "rw" };
        Ok(format!("{}:/root:{options}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent_runtime::profile::load_profile, config::AgentConfig};
    use std::{fs, os::unix::fs::symlink};

    fn place() -> (tempfile::TempDir, Config, LoadedProfile) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let mut cfg = Config::with_key("test");
        cfg.cloud = true;
        cfg.hermes.home = base.join("hub").display().to_string();
        cfg.outbox.db_path = base.join("data/outbox.db").display().to_string();
        let profile = load_profile(&cfg, &AgentConfig { name: "bip".into(), ..Default::default() });
        fs::create_dir_all(&profile.terminal.cwd).unwrap();
        (tmp, cfg, profile)
    }

    #[test]
    fn managed_reader_accepts_its_own_holder_and_keeps_its_home() {
        let (_tmp, cfg, p) = place();
        let initial = prepare(&cfg, &p).unwrap().unwrap();
        fs::write(initial.path.join("private"), b"mine").unwrap();
        fs::write(p.profile_dir.join("config.yaml"), "terminal:\n  docker_extra_args: ['--network=none']\n").unwrap();
        crate::shares::set_holder_arg(&cfg, "bip", &p.profile_dir, true).unwrap();
        let reader = load_profile(&cfg, &AgentConfig { name: "bip".into(), ..Default::default() });
        let holder = crate::shares::holder_arg(&cfg, "bip");
        assert_eq!(reader.terminal.docker_extra_args, ["--network=none", holder.as_str()]);
        let after = prepare(&cfg, &reader).unwrap().unwrap();
        assert_eq!(initial.identity, after.identity);
        assert_eq!(fs::read(after.path.join("private")).unwrap(), b"mine");
        assert_eq!(after.mount(false).unwrap(), format!("{}:/root:rw", initial.path.display()));
    }

    #[test]
    fn holder_exception_never_extends_to_a_different_mount() {
        let (_tmp, cfg, mut p) = place();
        let holder = crate::shares::holder_arg(&cfg, "bip");
        let mut other = cfg.clone();
        other.outbox.db_path = p.hub_dir.join("other/data.db").display().to_string();
        let foreign = crate::shares::holder_arg(&other, "bip");
        assert_ne!(holder, foreign);
        for bad in [
            crate::shares::holder_arg(&cfg, "other"),
            foreign,
            format!("{holder}:rw"),
            format!("{holder}-other"),
            "--volumes-from=foreign".into(),
            "--volumes-from".into(),
            "--mount=type=bind,src=/tmp,dst=/root".into(),
            "--volume=elsewhere:/root/cache".into(),
            "-vother:/root".into(),
            "--tmpfs=/root".into(),
        ] {
            p.terminal.docker_extra_args = vec![bad.clone()];
            assert!(prepare(&cfg, &p).is_err(), "{bad}");
            p.terminal.docker_extra_args.push(holder.clone());
            assert!(prepare(&cfg, &p).is_err(), "{bad}");
        }
        p.terminal.docker_extra_args = vec![holder.clone(), holder];
        assert!(prepare(&cfg, &p).is_err());
    }

    #[test]
    fn only_its_legacy_home_is_bound_and_workspace_remains_distinct() {
        let (_tmp, cfg, p) = place();
        let docker = p.profile_dir.join("sandboxes/docker");
        let old = docker.join("profile_bip-77fceca74b04/home");
        for name in ["prompt-backend-probe", "profile_neighbor", "profile_bip-other"] {
            fs::create_dir_all(docker.join(name).join("home")).unwrap();
        }
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("file.pdf"), b"legacy").unwrap();
        fs::write(p.terminal.cwd.join("file.pdf"), b"current").unwrap();
        fs::write(p.profile_dir.join("secret"), b"private").unwrap();
        let home = prepare(&cfg, &p).unwrap().unwrap();
        assert_eq!(home.path, old);
        assert_eq!(home.mount(true).unwrap(), format!("{}:/root:rw,Z", old.display()));
        assert!(!home.path.join("secret").exists());
        assert_eq!(fs::read(home.path.join("file.pdf")).unwrap(), b"legacy");
        assert_eq!(fs::read(p.terminal.cwd.join("file.pdf")).unwrap(), b"current");
        fs::write(home.path.join("report.bin"), [42]).unwrap();
        let next = prepare(&cfg, &p).unwrap().unwrap();
        assert_eq!(home.identity, next.identity);
        assert_eq!(fs::read(next.path.join("report.bin")).unwrap(), [42]);
        fs::create_dir_all(docker.join("profile_bip/home")).unwrap();
        assert!(prepare(&cfg, &p).is_err());
    }

    #[test]
    fn fresh_home_persists_but_no_external_or_shared_profile() {
        let (_tmp, mut cfg, mut p) = place();
        cfg.cloud = false;
        assert!(prepare(&cfg, &p).unwrap().is_none());
        cfg.cloud = true;
        p.coexist_hermes = true;
        assert!(prepare(&cfg, &p).unwrap().is_none());
        p.coexist_hermes = false;
        assert!(!p.profile_dir.join("sandboxes").exists());
        let home = prepare(&cfg, &p).unwrap().unwrap();
        assert_eq!(home.path, p.profile_dir.join("sandboxes/docker/profile_bip/home"));
        assert_eq!(home.mount(false).unwrap(), format!("{}:/root:rw", home.path.display()));
        p.terminal.docker_volumes.push("elsewhere:/root/cache".into());
        assert!(prepare(&cfg, &p).is_err());
        p.terminal.docker_volumes.clear();
        p.terminal.docker_volumes.push(format!("{}:/partage:ro", home.path.display()));
        assert!(prepare(&cfg, &p).is_err());
        p.terminal.docker_volumes.clear();
        cfg.agents.insert(
            "neighbor".into(),
            AgentConfig {
                name: "neighbor".into(),
                host_home: Some(p.profile_dir.display().to_string()),
                ..Default::default()
            },
        );
        assert!(prepare(&cfg, &p).is_err());
    }

    #[test]
    fn misplaced_or_replaced_home_and_hidden_skills_are_refused() {
        let (_tmp, cfg, p) = place();
        let target = p.hub_dir.join("profiles/other");
        fs::create_dir_all(&target).unwrap();
        let link = p.profile_dir.join("sandboxes");
        symlink(&target, &link).unwrap();
        assert!(prepare(&cfg, &p).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        fs::remove_file(link).unwrap();
        let home = prepare(&cfg, &p).unwrap().unwrap();
        let hidden = home.path.join(".hermes");
        symlink(&target, &hidden).unwrap();
        assert!(home.mount(false).is_err());
        fs::remove_file(&hidden).unwrap();
        fs::create_dir_all(hidden.join("skills")).unwrap();
        fs::write(hidden.join("skills/item"), b"existing").unwrap();
        assert!(home.mount(false).is_err());
        fs::remove_file(hidden.join("skills/item")).unwrap();
        fs::write(target.join("secret"), b"private").unwrap();
        fs::hard_link(target.join("secret"), home.path.join("alias")).unwrap();
        assert!(home.mount(false).is_err());
        fs::rename(&home.path, home.path.with_file_name("previous")).unwrap();
        fs::create_dir(&home.path).unwrap();
        assert!(home.mount(false).is_err());
        fs::remove_dir(&home.path).unwrap();
        symlink(&target, &home.path).unwrap();
        assert!(prepare(&cfg, &p).is_err());
    }
}
