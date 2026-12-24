//! Only the direct creator can hold this reservation. Never infer ownership
//! from an empty state.db, a session title, a retry, a claim or a spare.
use super::{install_home, AgentConfig, Config, SharedConfig, PROFILE_ID};
use crate::{agent_runtime::state_db::StateDb, beneath::Dir};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const TABLES: &[&str] =
    &["messages", "sessions", "system_prompts", "session_model_usage", "state_meta", "gateway_routing"];
const ACTIVE: &str = "SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0";

// Resolve only ancestors of configured roots. Never canonicalize a database,
// "profiles" or a profile name. The encrypted switch links the hub itself,
// but the destination is fixed by space::enable, not chosen by the link.
fn physical_root(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute() && !path.components().any(|c| c == std::path::Component::ParentDir), "invalid root");
    let parent = path.parent().context("missing parent")?;
    let name = path.file_name().context("missing root")?;
    Ok(parent.canonicalize()?.join(name))
}

type Id = (u64, u64);

fn optional<T>(value: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match value {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn dir_id(dir: &Dir) -> Result<Id> {
    let st = dir.stat_self()?;
    Ok((st.dev, st.ino))
}

fn file_id(path: &Path) -> Result<Id> {
    let m = path.symlink_metadata()?;
    ensure!(m.is_file() && m.nlink() == 1, "unsafe lab file");
    Ok((m.dev(), m.ino()))
}

fn check_journals(path: &Path, fresh: bool) -> Result<[Option<Id>; 3]> {
    let mut ids = [None; 3];
    for (id, suffix) in ids.iter_mut().zip(["-wal", "-shm", "-journal"]) {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        // no link: SQLite deletes it while we look (another connection's commit or close), it is gone
        if let Some(m) = optional(fs::symlink_metadata(name))?.filter(|m| m.nlink() > 0) {
            ensure!(!fresh && m.is_file() && m.nlink() == 1, "unsafe lab journal");
            *id = Some((m.dev(), m.ino()));
        }
    }
    Ok(ids)
}

fn checked_handle(path: &Path, id: Id, access: OpenFlags) -> Result<Connection> {
    check_journals(path, false)?;
    ensure!(file_id(path)? == id, "database changed");
    let db = Connection::open_with_flags(path, access | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    verify_handle(&db, path, id)?;
    Ok(db)
}

fn verify_handle(db: &Connection, path: &Path, id: Id) -> Result<[Option<Id>; 3]> {
    // Also ask the Unix VFS about the file SQLite actually opened. Two
    // pathname checks alone cannot detect a swap followed by a swap back.
    let mut moved = -1;
    db.file_control(Some("main"), rusqlite::FileControl::HasMoved(&mut moved))?;
    ensure!(moved == 0 && file_id(path)? == id, "database replaced");
    check_journals(path, false)
}

fn checked_open(path: &Path, id: Id) -> Result<Connection> {
    let db = checked_handle(path, id, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    crate::store::durable_writer(&db)?;
    Ok(db)
}

// Keep the physical directory and inode across clones. Only bootstrap can
// allocate a file. Neither a later writer nor recovery may recreate one.
#[derive(Debug)]
pub(crate) struct StateFile {
    dir: Dir,
    path: PathBuf,
    id: Id,
    volume: Option<(crate::sealed_keys::Place, Id)>,
}

pub(crate) enum ProfileAccess {
    Writer(Connection),
    Future(i64),
}

impl StateFile {
    pub(crate) fn pin(root: &Path, bootstrap: bool) -> Result<Self> {
        ensure!(!crate::profile_files::hands_off(root), "personal Hermes");
        let dir = Dir::open_exact(root)?;
        let path = root.join("state.db");
        let id = if bootstrap && optional(path.symlink_metadata())?.is_none() {
            check_journals(&path, true)?;
            let new = dir.create_new("state.db".as_ref())?;
            let meta = new.metadata()?;
            (meta.dev(), meta.ino())
        } else {
            file_id(&path)?
        };
        Ok(Self { dir, path, id, volume: None })
    }

    pub(crate) fn standalone(root: &Path) -> Result<Self> {
        Self::pin(&physical_root(root)?, true)
    }

    pub(crate) fn for_agent(config: &Config, agent: &AgentConfig, logical: &Path) -> Result<Self> {
        let home = PathBuf::from(install_home(config));
        let place = physical_place(config)?;
        let mount = crate::private_temp::verified_mount(&place)?;
        let bridge = Path::new(&config.outbox.db_path);
        let mut bootstrap = false;
        let root = if mount.is_some() || optional(bridge.symlink_metadata())?.is_some() {
            let roots = Roots::resolve(config)?;
            let root = if logical == home {
                roots.home.clone()
            } else {
                ensure!(logical == home.join("profiles").join(&agent.name), "unmanaged profile");
                roots.profile(&agent.name)?.real_path()?
            };
            if optional(root.join("state.db").symlink_metadata())?.is_none() {
                // Initial native setup for an unmarked legacy account only.
                ensure!(active(&roots.open_bridge()?)? == 0, "missing migrated profile");
                bootstrap = true;
            }
            root
        } else {
            // A standalone runtime may run before the first Store opens.
            // There is no authority to allocate a missing database here.
            ensure!(
                logical == home
                    || (PROFILE_ID.is_match(&agent.name) && logical == home.join("profiles").join(&agent.name))
            );
            let base = physical_root(&home)?;
            if logical == home {
                base
            } else {
                base.join("profiles").join(&agent.name)
            }
        };
        let mut state = Self::pin(&root, bootstrap)?;
        if let Some(dir) = mount {
            state.volume = Some((place, dir_id(&dir)?));
        }
        Ok(state)
    }

    fn check_root(&self) -> Result<()> {
        if let Some((place, mount)) = &self.volume {
            let open = crate::private_temp::verified_mount(place)?.context("missing private volume")?;
            ensure!(dir_id(&open)? == *mount, "private volume replaced");
        }
        let root = self.dir.real_path()?;
        ensure!(root.join("state.db") == self.path && !crate::profile_files::hands_off(&root), "profile changed");
        Ok(())
    }

    pub(crate) fn reader(&self) -> Result<Connection> {
        self.check_root()?;
        checked_handle(&self.path, self.id, OpenFlags::SQLITE_OPEN_READ_ONLY)
    }

    // One synchronous proof only. Never return the handle or carry a snapshot
    // into the next bridge transaction. A concurrent commit invalidates it.
    pub(crate) fn read_verified<T>(&self, read: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let db = self.reader()?;
        let version = || db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0));
        let before = version()?;
        // First access may have materialized the WAL and its shared memory.
        let journals = check_journals(&self.path, false)?;
        let result = read(&db)?;
        ensure!(db.is_autocommit() && version()? == before, "profile changed during read");
        self.check_root()?;
        ensure!(verify_handle(&db, &self.path, self.id)? == journals, "profile journal changed");
        Ok(result)
    }

    // Opening StateDb already needs the read-only preflight to report a
    // future schema. Consume it here, never store its verdict for later writes.
    pub(crate) fn initial_writer(&self) -> Result<ProfileAccess> {
        let version = StateDb::schema_version(&self.reader()?, false)?;
        if version > crate::agent_runtime::state_db::MAX_KNOWN_HERMES_SCHEMA_VERSION {
            return Ok(ProfileAccess::Future(version));
        }
        Ok(ProfileAccess::Writer(self.open_writer(false)?))
    }

    pub(crate) fn writer(&self, require_schema: bool) -> Result<Connection> {
        Self::known(&self.reader()?, require_schema)?;
        self.open_writer(require_schema)
    }

    fn known(db: &Connection, require_schema: bool) -> Result<()> {
        let version = StateDb::schema_version(db, require_schema)?;
        ensure!(version <= crate::agent_runtime::state_db::MAX_KNOWN_HERMES_SCHEMA_VERSION, "unknown profile schema");
        Ok(())
    }

    fn open_writer(&self, require_schema: bool) -> Result<Connection> {
        self.check_root()?;
        let db = checked_handle(&self.path, self.id, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        Self::known(&db, require_schema)?;
        crate::store::durable_writer(&db)?;
        Ok(db)
    }
}

#[derive(PartialEq, Eq)]
struct Roots {
    bridge: PathBuf,
    file: Id,
    data: Id,
    home: PathBuf,
    mount: Option<Id>,
}

fn physical_place(config: &Config) -> Result<crate::sealed_keys::Place> {
    let mut place = crate::sealed_keys::Place::of(config);
    place.data = physical_root(&place.data)?;
    // A fresh, unencrypted home need not have a space control directory.
    if place.space.parent().is_some_and(Path::is_dir) {
        place.space = physical_root(&place.space)?;
    }
    let expected_data = place.space.join("open/data");
    if place.data != expected_data && place.data.canonicalize()? == expected_data {
        place.data = expected_data;
    }
    Ok(place)
}

impl Roots {
    fn resolve(config: &Config) -> Result<Self> {
        let logical = PathBuf::from(install_home(config));
        ensure!(
            crate::profile_files::hands_off_home(config).is_none() && !crate::profile_files::hands_off(&logical),
            "personal Hermes"
        );
        let place = physical_place(config)?;
        let mount = crate::private_temp::verified_mount(&place)?;
        let data = Dir::open_exact(&place.data)?;
        let bridge = place.data.join(Path::new(&config.outbox.db_path).file_name().context("missing database")?);
        let file = file_id(&bridge)?;
        let home = if let Some(open) = &mount {
            let home = open.sub_one("hermes".as_ref())?;
            let expected = open.real_path()?.join("hermes");
            ensure!(
                home.real_path()? == expected
                    && logical.canonicalize()? == expected
                    && dir_id(&home)?.0 == dir_id(open)?.0
                    && file.0 == dir_id(open)?.0,
                "profile or outbox outside encrypted space"
            );
            expected
        } else {
            let home = physical_root(&logical)?;
            ensure!(!home.starts_with(place.space.join("open")), "unverified encrypted profile");
            home
        };
        ensure!(!crate::profile_files::hands_off(&home), "personal Hermes");
        Ok(Self { bridge, file, data: dir_id(&data)?, home, mount: mount.as_ref().map(dir_id).transpose()? })
    }

    fn open_bridge(&self) -> Result<Connection> {
        checked_open(&self.bridge, self.file)
    }

    // Generation zero also has legacy retries and cleanup. Validate existing
    // components before either can write through the logical profile path.
    fn existing(&self, name: &str) -> Result<Option<Dir>> {
        ensure!(PROFILE_ID.is_match(name) && name != "default", "unsafe profile name");
        let Some(home) = optional(Dir::open_exact(&self.home))? else {
            ensure!(self.mount.is_none() && optional(self.home.symlink_metadata())?.is_none(), "missing hub");
            return Ok(None);
        };
        let Some(profiles) = optional(home.sub_one("profiles".as_ref()))? else { return Ok(None) };
        let Some(dir) = optional(profiles.sub_one(name.as_ref()))? else { return Ok(None) };
        self.check_dir(&dir, name)?;
        let path = dir.real_path()?.join("state.db");
        if optional(path.symlink_metadata())?.is_some() {
            file_id(&path)?;
        }
        check_journals(&path, false)?;
        Ok(Some(dir))
    }

    fn profile(&self, name: &str) -> Result<Dir> {
        self.existing(name)?.context("missing profile")
    }

    fn check_dir(&self, dir: &Dir, name: &str) -> Result<()> {
        let path = self.home.join("profiles").join(name);
        let id = dir_id(dir)?;
        ensure!(
            dir.real_path()? == path
                && id == dir_id(&Dir::open_exact(&path)?)?
                && !crate::profile_files::hands_off(&path)
                && self.mount.is_none_or(|m| m.0 == id.0),
            "profile replaced"
        );
        Ok(())
    }

    fn reserve(&self, name: &str) -> Result<Dir> {
        let home = if self.mount.is_none() {
            Dir::open_exact(self.home.parent().context("missing parent")?)?
                .make_dirs(Path::new(self.home.file_name().context("missing hub")?), None)?
        } else {
            Dir::open_exact(&self.home)?
        };
        let profiles = home.make_dirs(Path::new("profiles"), None)?;
        let device = dir_id(&profiles)?.0;
        ensure!(self.mount.is_none_or(|m| m.0 == device), "profiles outside encrypted space");
        if let Some(deleted) = optional(profiles.sub_one(".deleted".as_ref()))? {
            ensure!(optional(deleted.stat(name.as_ref()))?.is_none(), "deleted profile");
        }
        profiles.mkdir(name.as_ref(), 0o700)?;
        let dir = profiles.sub_one(name.as_ref())?;
        self.check_dir(&dir, name)?;
        Ok(dir)
    }
}

// Resolve trusted aliases only at the data/hub boundary. A recovery must
// never create directories or files, even for an unmarked generation zero.
pub(crate) fn delivery_root(config: &Config, agent: &AgentConfig) -> Result<PathBuf> {
    let roots = Roots::resolve(config)?;
    let (logical, _) = crate::agent_runtime::profile::resolve_profile_dir(config, agent);
    let home = PathBuf::from(install_home(config));
    ensure!(!crate::profile_files::hands_off(&logical), "personal Hermes");
    if logical == home {
        return Ok(Dir::open_exact(&roots.home)?.real_path()?);
    }
    ensure!(logical == home.join("profiles").join(&agent.name), "unmanaged profile");
    Ok(roots.profile(&agent.name)?.real_path()?)
}

pub(crate) fn migration_bridge(config: &Config, write: bool) -> Result<Connection> {
    let roots = Roots::resolve(config)?;
    if write {
        roots.open_bridge()
    } else {
        checked_handle(&roots.bridge, roots.file, OpenFlags::SQLITE_OPEN_READ_ONLY)
    }
}

fn making(dir: &Dir) -> Result<bool> {
    Ok(optional(dir.stat(super::MAKING_MARK.as_ref()))?
        .is_some_and(|s| s.kind == crate::beneath::Kind::File && s.nlink == 1))
}

fn active(db: &Connection) -> Result<i64> {
    Ok(db.query_row(ACTIVE, [], |r| r.get(0))?)
}

fn private(config: &Config, name: &str) -> bool {
    crate::threads::lab::enabled()
        && crate::agent_runtime::is_enabled(Some(config), name)
        && !crate::family_thread::is_common(config, name)
        && !crate::project_agent::is_project(config, name)
        && crate::agent_shares::shared_with(config, name).is_empty()
        && !crate::agent_shares::is_shared_with_me(config, name)
}

// A failed positive-generation creation must not fall through to the
// unguarded resume path or delete a pre-existing or already registered file.
pub(super) fn protected(config: &Config, name: &str) -> bool {
    private(config, name)
        && !matches!(
            Roots::resolve(config).and_then(|roots| {
                let generation = active(&roots.open_bridge()?)?;
                if generation == 0 {
                    if let Some(dir) = roots.existing(name)? {
                        ensure!(making(&dir)?, "unowned profile");
                    }
                }
                Ok(generation)
            }),
            Ok(0)
        )
}

pub(super) struct Creation {
    roots: Roots,
    generation: i64,
    folder: PathBuf,
    reserved: Dir,
    existing_state: Option<Id>,
}

fn in_scope(config: &Config, agent: &AgentConfig, folder: &Path) -> bool {
    let name = &agent.name;
    PROFILE_ID.is_match(name)
        && name != "default"
        && crate::profile_files::hands_off_home(config).is_none()
        && !crate::profile_files::hands_off(folder)
        && agent.space.is_none()
        && agent.host_home.is_none()
        && agent.hermes_home.is_none()
        && agent.hermes_url == format!("{}/p/{name}", config.hermes.hub_url)
        && crate::agent_runtime::profile::resolve_profile_dir(config, agent).0 == folder
}

impl Creation {
    pub(super) fn begin(config: &Config, agent: &AgentConfig, planned: &str, resume: bool) -> Result<Option<Self>> {
        if !private(config, planned) {
            return Ok(None);
        }
        let roots = Roots::resolve(config)?;
        let generation = active(&roots.open_bridge()?)?;
        let folder = PathBuf::from(install_home(config)).join("profiles").join(planned);
        ensure!(planned == agent.name && in_scope(config, agent, &folder), "not a private profile");
        let reserved = if generation == 0 && resume {
            match roots.existing(planned)? {
                Some(dir) => {
                    ensure!(config.agents.contains_key(planned) || making(&dir)?, "unowned profile");
                    dir
                }
                None => roots.reserve(planned)?,
            }
        } else {
            ensure!(!resume && !config.agents.contains_key(planned), "not a new private profile");
            roots.reserve(planned)?
        };
        let state = reserved.real_path()?.join("state.db");
        let existing_state = if resume && optional(state.symlink_metadata())?.is_some() {
            let id = file_id(&state)?;
            ensure_unmigrated(&checked_handle(&state, id, OpenFlags::SQLITE_OPEN_READ_ONLY)?)?;
            Some(id)
        } else {
            None
        };
        Ok(Some(Self { roots, generation, folder, reserved, existing_state }))
    }

    fn migrated(&self) -> bool {
        self.generation > 0
    }

    // No await while locked. The registry must commit BEFORE publishing the
    // config. Reacquire and recheck both databases across that commit boundary.
    pub(super) fn publish(
        self,
        shared: &SharedConfig,
        agent: &AgentConfig,
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let config = shared.get();
        ensure!(Roots::resolve(&config)? == self.roots, "lab roots changed");
        let mut bridge = self.roots.open_bridge()?;
        let tx = bridge.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let check = |db: &Connection| -> Result<()> {
            let current = shared.get();
            ensure!(
                current.outbox.db_path == config.outbox.db_path
                    && Roots::resolve(&current)? == self.roots
                    && active(db)? == self.generation
                    && private(&current, &agent.name)
                    && in_scope(&current, agent, &self.folder),
                "lab scope changed"
            );
            self.roots.check_dir(&self.reserved, &agent.name)?;
            if self.migrated() {
                ensure!(!current.agents.contains_key(&agent.name), "profile already published");
            }
            Ok(())
        };
        check(&tx)?;
        let dir = &self.reserved;
        let state = dir.real_path()?.join("state.db");
        if let Some(file) = self.existing_state {
            // Only a generation-zero retry may reuse an existing state. Do
            // not initialize or repair a file whose creator is no longer here.
            let pinned = StateFile::pin(&dir.real_path()?, false)?;
            ensure!(pinned.id == file, "profile replaced");
            let mut db = pinned.writer(true)?;
            let proof = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_unmigrated(&proof)?;
            ensure!(
                proof.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE title=? AND archived=0
                AND hidden=0 AND parent_session_id IS NULL)",
                    [crate::threads::LEGACY_MAIN_TITLE],
                    |r| r.get::<_, bool>(0)
                )?,
                "missing Bot Chat"
            );
            check(&tx)?;
            ensure!(file_id(&state)? == file, "profile replaced");
            return publish();
        }
        check_journals(&state, true)?;
        // Exclusive, descriptor-relative creation. Do not follow a replacement
        // directory during the gap between reservation and schema installation.
        let new = dir.create_new("state.db".as_ref())?;
        let meta = new.metadata()?;
        let file = (meta.dev(), meta.ino());
        let origin = uuid::Uuid::new_v4().simple().to_string();
        if self.migrated() {
            register(&tx, &agent.name, &origin, self.generation)?;
        }
        check(&tx)?;
        let mut profile = checked_open(&state, file)?;
        ensure!(new.metadata()?.len() == 0, "nonempty profile");
        StateDb::configure_profile_writer(&profile)?;
        StateDb::initialize_schema(&profile, true)?;
        if self.migrated() {
            initialize(&mut profile, &agent.name, &origin, self.generation)?;
        }
        let prof = crate::agent_runtime::profile::load_profile(&config, agent);
        crate::store::check_writer(&profile)?;
        StateDb::insert_session(
            &profile,
            crate::threads::LEGACY_MAIN_TITLE,
            &prof.hermes_profile_name,
            Some(&prof.model.model),
            false,
            crate::hermes::TitleSource::Api,
        )
        .map_err(anyhow::Error::msg)?;
        let proof = profile.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !self.migrated() {
            ensure_unmigrated(&proof)?;
            check(&tx)?;
            ensure!(file_id(&state)? == file, "profile replaced");
            return publish();
        }
        ensure!(active(&proof)? == self.generation && proof.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_profile_origin WHERE singleton=1 AND agent=? AND origin=? AND born=?)",
            params![agent.name, origin, self.generation], |r| r.get::<_,bool>(0))? && proof.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s JOIN lab_repair_keys k ON k.name='sessions' AND k.pk=json_array(s.id)
             WHERE s.title=? AND s.archived=0 AND s.hidden=0 AND s.parent_session_id IS NULL)",
            [crate::threads::LEGACY_MAIN_TITLE], |r| r.get::<_,bool>(0))?, "missing tracked Bot Chat");
        check(&tx)?;
        ensure!(file_id(&state)? == file, "profile replaced");
        crate::store::check_writer(&tx)?;
        tx.commit()?;
        let gate = bridge.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check(&gate)?;
        ensure!(
            file_id(&state)? == file && registered(&gate, &agent.name, &origin, self.generation)?,
            "lab registration changed"
        );
        // gate and proof only hold locks. All writes have already committed.
        publish()
    }
}

fn ensure_unmigrated(db: &Connection) -> Result<()> {
    ensure!(
        !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN
                 ('lab_migration','lab_profile_origin','lab_repair_keys'))",
            [],
            |r| r.get::<_, bool>(0)
        )?,
        "unexpected migrated profile"
    );
    Ok(())
}

// A pending welcome may outlive both the creator and its SQLite locks.
// Never initialize a database here. In particular, keep the mark and the
// pending welcome during maintenance or if a different profile was restored.
pub(super) fn finish_published(config: &Config, agent: &AgentConfig) -> Result<()> {
    let roots = Roots::resolve(config)?;
    let folder = PathBuf::from(install_home(config)).join("profiles").join(&agent.name);
    ensure!(private(config, &agent.name) && in_scope(config, agent, &folder), "profile scope changed");
    let dir = roots.profile(&agent.name)?;
    let path = dir.real_path()?.join("state.db");
    let file = file_id(&path)?;
    let mut bridge = roots.open_bridge()?;
    let gate = bridge.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let generation = active(&gate)?;
    ensure!(Roots::resolve(config)? == roots, "lab roots changed");
    roots.check_dir(&dir, &agent.name)?;
    let pinned = StateFile::pin(&dir.real_path()?, false)?;
    ensure!(pinned.id == file, "profile replaced");
    let mut profile = pinned.writer(true)?;
    let proof = profile.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if generation == 0 {
        ensure_unmigrated(&proof)?;
    } else {
        ensure!(active(&proof)? == generation, "inactive profile");
        let (origin, born): (String, i64) = proof.query_row(
            "SELECT origin,born FROM lab_profile_origin WHERE singleton=1 AND agent=?",
            [&agent.name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // Repair advances the active generation, never the generation of birth.
        let known: bool = gate.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_native_profiles p
             JOIN lab_repair_keys k ON k.name='lab_native_profiles' AND k.pk=json_array(p.agent)
             JOIN lab_migration m ON m.singleton=1 AND m.dirty=1 AND p.born BETWEEN 1 AND m.generation
             WHERE p.agent=? AND p.origin=? AND p.born=?)",
            params![agent.name, origin, born],
            |r| r.get(0),
        )?;
        ensure!(known, "profile registration changed");
    }
    ensure!(Roots::resolve(config)? == roots && file_id(&path)? == file, "profile replaced");
    roots.check_dir(&dir, &agent.name)?;
    if let Err(e) = dir.unlink(super::MAKING_MARK.as_ref()) {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e.into());
        }
    }
    Ok(())
}

fn registered(db: &Connection, agent: &str, origin: &str, generation: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM lab_native_profiles p JOIN lab_repair_keys k
        ON k.name='lab_native_profiles' AND k.pk=json_array(p.agent)
        JOIN lab_migration m ON m.singleton=1 AND m.phase='active' AND m.generation=p.born AND m.dirty=1
        WHERE p.agent=? AND p.origin=? AND p.born=?)",
        params![agent, origin, generation],
        |r| r.get(0),
    )?)
}

fn register(db: &Connection, agent: &str, origin: &str, generation: i64) -> Result<()> {
    // Older positive generations predate the registry. Require the actual
    // importer's journal and guard, never a manually incremented g0 marker.
    let guard: String =
        db.query_row("SELECT sql FROM sqlite_master WHERE type='trigger' AND name='guard_threads_INSERT'", [], |r| {
            r.get(0)
        })?;
    let expected = include_str!("lab_track.sql")
        .split_once("END;")
        .unwrap()
        .0
        .replace("{table}", "threads")
        .replace("{operation}", "INSERT")
        .replace("{generation}", &generation.to_string())
        + "END";
    ensure!(
        generation > 0
            && active(db)? == generation
            && guard.split_whitespace().eq(expected.split_whitespace())
            && db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM threads WHERE agent=? COLLATE NOCASE)
         AND NOT EXISTS(SELECT 1 FROM lab_import_gaps WHERE name='threads')",
                [agent],
                |r| r.get::<_, bool>(0)
            )?,
        "unproven migration or known profile"
    );
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='lab_native_profiles')", [], |r| {
        r.get::<_, bool>(0)
    })? {
        db.execute_batch(include_str!("lab_registry.sql"))?;
        track(db, "lab_native_profiles", generation)?;
    }
    db.execute("INSERT INTO lab_native_profiles VALUES(?,?,?)", params![agent, origin, generation])?;
    ensure!(registered(db, agent, origin, generation)?, "untracked profile");
    Ok(())
}

fn initialize(db: &mut Connection, agent: &str, origin: &str, generation: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure!(
        generation > 0
            && tx.query_row(
                "SELECT (SELECT version FROM schema_version)=34
        AND NOT EXISTS(SELECT 1 FROM sessions) AND NOT EXISTS(SELECT 1 FROM messages)",
                [],
                |r| r.get::<_, bool>(0)
            )?
            && tx.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "not a fresh native schema"
    );
    tx.execute_batch(include_str!("lab_profile.sql"))?;
    tx.execute("INSERT INTO lab_profile_origin VALUES(1,?,?,?)", params![agent, origin, generation])?;
    tx.execute("INSERT INTO lab_migration VALUES(1,'active',?,1)", [generation])?;
    for table in TABLES {
        track(&tx, table, generation)?;
    }
    tx.commit()?;
    Ok(())
}

// Same key encoding and OLD + NEW semantics as migration.py::track.
pub(crate) fn track(db: &Connection, table: &str, generation: i64) -> Result<()> {
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info(?) WHERE pk>0 ORDER BY pk")?;
    let fields = stmt.query_map([table], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(!fields.is_empty(), "missing profile key");
    let change = |row: &str| {
        let key = fields.iter().map(|f| format!(r#"{row}."{}""#, f.replace('"', "\"\""))).collect::<Vec<_>>().join(",");
        format!("INSERT INTO lab_repair_keys VALUES ('{table}',json_array({key})) ON CONFLICT DO NOTHING;")
    };
    let old = change("OLD");
    let new = change("NEW");
    for (operation, changes) in [("UPDATE", format!("{old} {new}")), ("INSERT", new), ("DELETE", old)] {
        db.execute_batch(
            &include_str!("lab_track.sql")
                .replace("{table}", table)
                .replace("{operation}", operation)
                .replace("{generation}", &generation.to_string())
                .replace("{changes}", &changes),
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn migrate_form_fixture(config: &Config) {
    let bridge = Roots::resolve(config).unwrap().open_bridge().unwrap();
    bridge
        .execute_batch(
            "UPDATE lab_migration SET generation=7;
         CREATE TABLE lab_import_gaps(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
         CREATE TABLE lab_repair_keys(name TEXT,pk TEXT,PRIMARY KEY(name,pk));",
        )
        .unwrap();
    track(&bridge, "threads", 7).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents_admin::{ensure_rust_served, hub_agent, publish_profile};

    fn open_profile(cfg: &Config, name: &str) -> Result<Connection> {
        let path = Roots::resolve(cfg)?.profile(name)?.real_path()?.join("state.db");
        checked_open(&path, file_id(&path)?)
    }

    fn place(root: &Path) -> (Config, AgentConfig, Connection) {
        assert!(crate::threads::lab::enabled());
        let mut cfg = Config::with_key("test");
        cfg.hermes.home = root.join("home").display().to_string();
        cfg.hermes.rust_agent = true;
        cfg.hermes.hub_url = "http://127.0.0.1:1".into();
        cfg.outbox.db_path = root.join("bridge.db").display().to_string();
        let db = Connection::open(&cfg.outbox.db_path).unwrap();
        db.execute_batch(include_str!("../threads/lab.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO lab_migration VALUES(1,'active',7,0);
            CREATE TABLE lab_import_gaps(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
            CREATE TABLE lab_repair_keys(name TEXT,pk TEXT,PRIMARY KEY(name,pk));
            CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT);",
        )
        .unwrap();
        track(&db, "threads", 7).unwrap();
        let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
        (cfg, agent, db)
    }

    #[test]
    fn opening_verified_reader_rejects_stale_or_replaced_proofs() {
        if crate::test_process::lab() {
            return;
        }
        use std::os::unix::fs::symlink;
        assert!(crate::threads::lab::enabled());
        for fault in ["commit", "snapshot", "file", "dir", "link", "hard", "journal", "sidecar", "personal"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap().join("profile");
            let runtime = StateDb::open(&root).unwrap();
            let pin = StateFile::pin(&root, false).unwrap();
            let state = root.join("state.db");
            let saved = tmp.path().join("saved");
            let version = |db: &Connection| StateDb::schema_version(db, true);
            assert_eq!(pin.read_verified(|db| {
                assert!(db.execute("DELETE FROM sessions", []).is_err());
                Ok(version(db)?)
            }).unwrap(), 34);
            let result = pin.read_verified(|db| {
                let read = version(db)?;
                match fault {
                    "commit" => runtime.ensure_session_for("changed", "bip", None, false)?,
                    "snapshot" => db.execute_batch("BEGIN; SELECT version FROM schema_version")?,
                    "file" | "link" => {
                        fs::rename(&state, &saved)?;
                        if fault == "file" {
                            fs::copy(&saved, &state)?;
                        } else {
                            symlink(&saved, &state)?;
                        }
                    }
                    "dir" => {
                        fs::rename(&root, &saved)?;
                        fs::create_dir(&root)?;
                        fs::rename(saved.join("state.db"), &state)?;
                    }
                    "hard" => fs::hard_link(&state, &saved)?,
                    "journal" => symlink(&saved, root.join("state.db-journal"))?,
                    "sidecar" => {
                        let wal = root.join("state.db-wal");
                        fs::rename(&wal, &saved)?;
                        fs::copy(&saved, &wal)?;
                    }
                    "personal" => crate::profile_files::set_hands_off(Some(root.clone())),
                    _ => unreachable!(),
                }
                Ok(read)
            });
            assert!(result.is_err(), "{fault}");
            if fault == "commit" {
                assert_eq!(pin.read_verified(|db| Ok(db.query_row(
                    "SELECT count(*) FROM sessions WHERE id='changed'", [], |row| row.get::<_, i64>(0),
                )?)).unwrap(), 1);
            }
        }
    }

    #[test]
    fn opening_preflight_is_never_reused_after_initialization() {
        if crate::test_process::lab() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let runtime = StateDb::open(&root).unwrap();
        let pin = StateFile::pin(&root, false).unwrap();
        let ProfileAccess::Writer(writer) = pin.initial_writer().unwrap() else { panic!("expected writer") };
        crate::store::check_writer(&writer).unwrap();
        runtime.ensure_session_for("first", "bip", None, false).unwrap();
        for change in ["PRAGMA user_version=99999", "UPDATE schema_version SET version=99999"] {
            writer.execute_batch(change).unwrap();
            assert!(matches!(pin.initial_writer().unwrap(), ProfileAccess::Future(99999)));
            assert!(StateDb::open(&root).unwrap().is_read_only());
            assert!(runtime.clone().ensure_session_for("future", "bip", None, false).is_err());
            assert!(pin.writer(true).is_err());
            writer.execute_batch("PRAGMA user_version=0; UPDATE schema_version SET version=34").unwrap();
        }
        assert_eq!(writer.query_row("SELECT count(*) FROM sessions", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
        runtime.ensure_session_for("second", "bip", None, false).unwrap();
    }

    #[test]
    fn fresh_lab_keeps_unmarked_profiles() {
        if crate::test_process::lab() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (cfg, agent, db) = place(temp.path());
        db.execute_batch(
            "UPDATE lab_migration SET generation=0; DROP TABLE lab_repair_keys; DROP TABLE lab_import_gaps",
        )
        .unwrap();
        let shared = SharedConfig::new(cfg.clone());
        let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
        assert!(!ticket.migrated());
        assert!(!ticket.folder.join("state.db").exists());
        ticket.publish(&shared, &agent, || publish_profile(&shared, &agent)).unwrap();
        let profile = open_profile(&cfg, &agent.name).unwrap();
        assert!(active(&profile).is_err());
        assert!(shared.get().agents.contains_key("lilas"));
        let retry = Creation::begin(&shared.get(), &agent, "lilas", true).unwrap().unwrap();
        retry.publish(&shared, &agent, || Ok(())).unwrap();
        assert_eq!(profile.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    #[test]
    fn durability_creation_writers_and_personal_scope() {
        if crate::test_process::lab() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (mut cfg, agent, _db) = place(temp.path());
        let bridge = Path::new(&cfg.outbox.db_path);
        let folder = temp.path().join("home/profiles/lilas");
        let profile = crate::agent_runtime::state_db::StateDb::open(&folder).unwrap();
        for path in [bridge, profile.path(), bridge, profile.path()] {
            let writer = if path == bridge {
                Roots::resolve(&cfg).unwrap().open_bridge().unwrap()
            } else {
                open_profile(&cfg, &agent.name).unwrap()
            };
            assert_eq!(writer.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
        }
        assert!(crate::threads::lab::managed_profile(&cfg, &agent));
        cfg.hermes.coexist_hermes = true;
        assert!(!crate::threads::lab::managed_profile(&cfg, &agent));
    }

    #[test]
    fn registration_precedes_publication_and_survives_reopen() {
        if crate::test_process::lab() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (cfg, agent, db) = place(temp.path());
        db.execute_batch(
            "CREATE TABLE registry_levels(level INTEGER);
            CREATE TRIGGER registry_level AFTER INSERT ON lab_repair_keys WHEN NEW.name='lab_native_profiles'
            BEGIN INSERT INTO registry_levels SELECT synchronous FROM pragma_synchronous; END;",
        )
        .unwrap();
        let shared = SharedConfig::new(cfg.clone());
        let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
        assert!(!shared.get().agents.contains_key("lilas"));
        ticket.publish(&shared, &agent, || publish_profile(&shared, &agent)).unwrap();
        assert!(shared.get().agents.contains_key("lilas"));
        let profile = open_profile(&cfg, &agent.name).unwrap();
        let origin: String = profile.query_row("SELECT origin FROM lab_profile_origin", [], |r| r.get(0)).unwrap();
        assert!(registered(&db, "lilas", &origin, 7).unwrap());
        assert_eq!(db.query_row("SELECT level FROM registry_levels", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(profile.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0)).unwrap(), "wal");
        ensure_rust_served(&cfg, &agent, true).unwrap();
        assert_eq!(profile.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        profile.execute_batch("UPDATE lab_migration SET phase='maintenance'").unwrap();
        assert!(profile.execute("DELETE FROM sessions", []).is_err());
        profile.execute_batch("UPDATE lab_migration SET phase='active',generation=8").unwrap();
        assert!(profile.execute("DELETE FROM sessions", []).is_err());
    }

    #[test]
    fn phase_generation_or_replacement_prevents_publication() {
        if crate::test_process::lab() {
            return;
        }
        for change in ["phase='maintenance'", "generation=8", "generation=0", "dirty=0"] {
            let temp = tempfile::tempdir().unwrap();
            let (cfg, agent, db) = place(temp.path());
            let shared = SharedConfig::new(cfg.clone());
            let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
            let path = ticket.folder.join("state.db");
            if change == "dirty=0" {
                fs::write(&path, "foreign").unwrap();
            }
            db.execute(&format!("UPDATE lab_migration SET {change}"), []).unwrap();
            assert!(ticket.publish(&shared, &agent, || publish_profile(&shared, &agent)).is_err());
            assert!(!shared.get().agents.contains_key("lilas"));
            assert!(!path.exists() || fs::read(&path).unwrap() == b"foreign");
            assert_eq!(db.query_row("SELECT count(*) FROM lab_repair_keys", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    #[test]
    fn no_adoption_or_success_on_session_failure() {
        if crate::test_process::lab() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (mut cfg, mut agent, _db) = place(temp.path());
        let folder = PathBuf::from(&cfg.hermes.home).join("profiles/lilas");
        cfg.hermes.coexist_hermes = true;
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        cfg.hermes.coexist_hermes = false;
        agent.host_home = Some(cfg.hermes.home.clone());
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        agent.host_home = None;
        assert!(Creation::begin(&cfg, &agent, "lilas", true).is_err());
        assert!(!folder.exists());
        crate::agent_runtime::state_db::StateDb::open(&folder).unwrap();
        let profile = open_profile(&cfg, &agent.name).unwrap();
        profile
            .execute_batch(
                "CREATE TRIGGER reject_session BEFORE INSERT ON sessions
            BEGIN SELECT RAISE(ABORT,'disk fault'); END;",
            )
            .unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(ensure_rust_served(&cfg, &agent, true).is_err());
        assert!(active(&profile).is_err());
    }

    #[test]
    fn durability_exclusive_schema_rejects_downgrade_and_replacement() {
        if crate::test_process::lab() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (cfg, agent, _db) = place(&root);
        let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
        let dir = ticket.reserved.real_path().unwrap();
        let state = dir.join("state.db");
        let new = ticket.reserved.create_new("state.db".as_ref()).unwrap();
        let meta = new.metadata().unwrap();
        let db = checked_open(&state, (meta.dev(), meta.ino())).unwrap();
        StateDb::configure_profile_writer(&db).unwrap();
        assert_eq!(db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        db.execute_batch("PRAGMA synchronous=NORMAL").unwrap();
        assert!(StateDb::initialize_schema(&db, true).is_err());
        assert_eq!(db.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        StateDb::configure_profile_writer(&db).unwrap();
        StateDb::initialize_schema(&db, true).unwrap();
        drop(db);
        let runtime = StateDb::open_for_agent(&dir, &cfg, &agent).unwrap();
        let saved = dir.join("saved");
        fs::rename(&state, &saved).unwrap();
        assert!(runtime.clone().ensure_session_for("gone", "lilas", None, false).is_err());
        assert!(StateDb::open_for_agent(&dir, &cfg, &agent).is_err());
        assert!(StateDb::sync_recovered(&dir).is_err());
        assert!(!state.exists());
        fs::copy(&saved, &state).unwrap();
        assert!(runtime.ensure_session_for("other", "lilas", None, false).is_err());
        fs::remove_file(&state).unwrap();
        std::os::unix::fs::symlink(&saved, &state).unwrap();
        assert!(StateDb::sync_recovered(&dir).is_err());
        fs::remove_file(&state).unwrap();
        fs::hard_link(&saved, &state).unwrap();
        assert!(StateDb::sync_recovered(&dir).is_err());
        fs::remove_file(&state).unwrap();
        fs::rename(&saved, &state).unwrap();
        let db = open_profile(&cfg, "lilas").unwrap();
        db.execute_batch("UPDATE schema_version SET version=99999").unwrap();
        assert!(runtime.ensure_session_for("future", "lilas", None, false).is_err());
        assert!(StateDb::sync_recovered(&dir).is_err());
        let foreign = StateDb::open_for_agent(&dir, &cfg, &agent).unwrap();
        assert!(foreign.is_read_only());
        assert_eq!(foreign.unknown_schema_version(), Some(99999));
        assert_eq!(db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    fn publish(cfg: &Config, agent: &AgentConfig) -> Result<()> {
        let shared = SharedConfig::new(cfg.clone());
        let ticket = Creation::begin(cfg, agent, &agent.name, false)?.unwrap();
        ticket.publish(&shared, agent, || publish_profile(&shared, agent))
    }

    #[test]
    #[ignore = "Linux, BIP_TEST_PROFILE_ORIGINS contains both migrated synthetic copies"]
    fn linked_origins_create_and_finish_on_both_imports() {
        let Some(sources) = std::env::var_os("BIP_TEST_PROFILE_ORIGINS") else { return };
        for version in ["1", "6"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let data = root.join("real/account");
            fs::create_dir_all(&data).unwrap();
            std::os::unix::fs::symlink(root.join("real"), root.join("linked")).unwrap();
            let alias = root.join("linked/account");
            fs::copy(Path::new(&sources).join(version), data.join("bridge.db")).unwrap();
            let mut cfg = Config::with_key("test");
            cfg.hermes.home = alias.join("home").display().to_string();
            cfg.hermes.rust_agent = true;
            cfg.hermes.hub_url = "http://127.0.0.1:1".into();
            cfg.outbox.db_path = alias.join("bridge.db").display().to_string();
            let _store = crate::store::Store::open(&cfg.outbox.db_path).unwrap();
            let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
            publish(&cfg, &agent).unwrap();
            let mark = data.join("home/profiles/lilas").join(super::super::MAKING_MARK);
            fs::write(&mark, "pending").unwrap();
            finish_published(&cfg, &agent).unwrap();
            assert!(!mark.exists());
            let state = open_profile(&cfg, &agent.name).unwrap();
            assert_eq!(active(&state).unwrap(), 1);
            let dir = delivery_root(&cfg, &agent).unwrap();
            // The runtime opens the configured alias. Recovery uses the pinned physical path.
            let (logical, _) = crate::agent_runtime::profile::resolve_profile_dir(&cfg, &agent);
            assert_eq!(logical, alias.join("home/profiles/lilas"));
            assert_eq!(dir, mark.parent().unwrap());
            assert!(StateDb::open_for_agent(&dir, &cfg, &agent).is_err());
            let runtime = StateDb::open_for_agent(&logical, &cfg, &agent).unwrap();
            runtime.ensure_session_for("cross", "lilas", None, false).unwrap();
            let recovered = StateDb::sync_recovered(&dir).unwrap();
            assert_eq!(recovered.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
            assert_eq!(active(&recovered).unwrap(), 1);
            assert_eq!(state.execute("DELETE FROM sessions WHERE id='cross'", []).unwrap(), 1);
            assert_eq!(state.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
            println!("0.23.{version} active g1, registered and resumed");
        }
    }

    #[test]
    fn linked_ancestors_create_and_resume_but_never_follow_profile_links() {
        if crate::test_process::lab() {
            return;
        }
        use std::os::unix::fs::symlink;
        for (outbox, home) in [(true, false), (false, true), (true, true)] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let real = root.join("real/account");
            fs::create_dir_all(&real).unwrap();
            symlink(root.join("real"), root.join("alias")).unwrap();
            let alias = root.join("alias/account");
            let (mut cfg, _, _db) = place(&real);
            if outbox {
                cfg.outbox.db_path = alias.join("bridge.db").display().to_string();
            }
            if home {
                cfg.hermes.home = alias.join("home").display().to_string();
            }
            let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
            publish(&cfg, &agent).unwrap();
            let folder = real.join("home/profiles/lilas");
            let mark = folder.join(super::super::MAKING_MARK);
            fs::write(&mark, "pending").unwrap();
            let rose = hub_agent(&cfg, "rose", "Rose", "other");
            publish(&cfg, &rose).unwrap();
            let state = folder.join("state.db");
            let saved = folder.join("saved");
            let db = open_profile(&cfg, &agent.name).unwrap();
            db.execute_batch("UPDATE lab_migration SET generation=6").unwrap();
            assert!(finish_published(&cfg, &agent).is_err());
            assert!(mark.is_file());
            db.execute_batch("UPDATE lab_migration SET generation=7").unwrap();
            drop(db);
            fs::rename(&state, &saved).unwrap();
            for target in [&saved, &real.join("home/profiles/rose/state.db")] {
                symlink(target, &state).unwrap();
                assert!(finish_published(&cfg, &agent).is_err());
                fs::remove_file(&state).unwrap();
                fs::hard_link(target, &state).unwrap();
                assert!(finish_published(&cfg, &agent).is_err());
                fs::remove_file(&state).unwrap();
                fs::copy(target, &state).unwrap();
                if target != &saved {
                    assert!(finish_published(&cfg, &agent).is_err());
                }
                fs::remove_file(&state).unwrap();
                assert!(mark.is_file());
            }
            fs::rename(saved, &state).unwrap();
            let away = root.join("away");
            fs::rename(&folder, &away).unwrap();
            symlink(&away, &folder).unwrap();
            assert!(finish_published(&cfg, &agent).is_err());
            assert!(mark.is_file());
            fs::remove_file(&folder).unwrap();
            fs::rename(away, &folder).unwrap();
            finish_published(&cfg, &agent).unwrap();
            assert!(!mark.exists());
        }
    }

    #[test]
    fn missing_bridge_is_never_bootstrapped_by_creation() {
        if crate::test_process::lab() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, agent, db) = place(tmp.path());
        drop(db);
        let path = Path::new(&cfg.outbox.db_path);
        fs::remove_file(path).unwrap();
        assert!(protected(&cfg, "lilas"));
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(!path.exists() && !Path::new(&cfg.hermes.home).join("profiles").exists());
        let _store = crate::store::Store::open(&cfg.outbox.db_path).unwrap();
        assert!(!protected(&cfg, "lilas"));
        assert!(!Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap().migrated());
    }

    #[test]
    fn reject_replaced_anchors_and_unsafe_files() {
        if crate::test_process::lab() {
            return;
        }
        use std::os::unix::fs::symlink;
        for fault in ["bridge", "hard", "link", "profiles", "folder", "journal", "retarget", "personal"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let (mut cfg, agent, db) = place(&root);
            let profiles = root.join("home/profiles");
            let folder = profiles.join("lilas");
            let outside = root.join("personal");
            fs::create_dir(&outside).unwrap();
            let path = root.join("bridge.db");
            if fault == "personal" {
                cfg.hermes.coexist_hermes = true;
            }
            if fault == "profiles" {
                fs::create_dir_all(profiles.parent().unwrap()).unwrap();
                symlink(&outside, &profiles).unwrap();
            }
            if fault == "hard" {
                fs::hard_link(&path, root.join("hard")).unwrap();
            }
            if fault == "link" {
                fs::rename(&path, root.join("real.db")).unwrap();
                symlink(root.join("real.db"), &path).unwrap();
            }
            if matches!(fault, "hard" | "link" | "profiles" | "personal") {
                assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
                assert!(!folder.exists());
            } else {
                let ticket = Creation::begin(&cfg, &agent, "lilas", false).unwrap().unwrap();
                match fault {
                    "bridge" => {
                        fs::rename(&path, root.join("old")).unwrap();
                        fs::copy(root.join("old"), &path).unwrap();
                    }
                    "folder" => {
                        fs::rename(&folder, root.join("old")).unwrap();
                        fs::create_dir(&folder).unwrap();
                    }
                    "journal" => symlink(outside.join("missing"), folder.join("state.db-wal")).unwrap(),
                    "retarget" => {
                        fs::rename(&profiles, root.join("old")).unwrap();
                        symlink(root.join("old"), &profiles).unwrap();
                    }
                    _ => unreachable!(),
                }
                let shared = SharedConfig::new(cfg);
                assert!(ticket.publish(&shared, &agent, || panic!("unsafe publication")).is_err());
                assert!(!folder.join("state.db").exists());
            }
            assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
            assert_eq!(db.query_row("SELECT count(*) FROM lab_repair_keys", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    #[test]
    fn encrypted_profile_requires_live_mount_and_exact_destinations() {
        if crate::test_process::lab() {
            return;
        }
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let space = root.join("space");
        if std::env::var_os("BIP_TEST_PROFILE_CHILD").is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("BIP_TEST_PROFILE_CHILD", "1")
                .env(crate::space::DIR_ENV, &space)
                .env(crate::space::FAKE_ENV, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            return;
        }
        let space = crate::space::default_dir();
        assert!(space.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        let mount = space.join("open");
        let data = mount.join("data");
        let home = mount.join("hermes");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir(&home).unwrap();
        let alias = root.join("hub");
        symlink(&home, &alias).unwrap();
        let (mut cfg, _, _db) = place(&data);
        cfg.hermes.home = alias.display().to_string();
        let agent = hub_agent(&cfg, "lilas", "Lilas", "key");
        let marker = mount.join(crate::space::MARKER);
        let settings = space.join("space.json");
        fs::write(&settings, r#"{"enabled":true,"backend":"fake"}"#).unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(!home.join("profiles").exists());
        fs::write(&marker, "open").unwrap();
        fs::write(&settings, r#"{"enabled":true,"backend":"gocryptfs"}"#).unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        fs::write(&settings, r#"{"enabled":true,"backend":"fake"}"#).unwrap();
        symlink(&data, root.join("outbox")).unwrap();
        cfg.outbox.db_path = root.join("outbox/bridge.db").display().to_string();
        publish(&cfg, &agent).unwrap();
        let mark = home.join("profiles/lilas").join(super::super::MAKING_MARK);
        fs::write(&mark, "pending").unwrap();
        let rose = hub_agent(&cfg, "rose", "Rose", "other");
        let ticket = Creation::begin(&cfg, &rose, "rose", false).unwrap().unwrap();
        let logical = alias.join("profiles/lilas");
        let runtime = StateDb::open_for_agent(&logical, &cfg, &agent).unwrap();
        let physical = delivery_root(&cfg, &agent).unwrap();
        assert_eq!(physical, home.join("profiles/lilas"));
        StateDb::sync_recovered(&physical).unwrap();
        fs::remove_file(&marker).unwrap();
        assert!(runtime.clone().ensure_session_for("closed", "lilas", None, false).is_err());
        assert!(StateDb::open_for_agent(&logical, &cfg, &agent).is_err());
        assert!(delivery_root(&cfg, &agent).is_err());
        assert!(ticket.publish(&SharedConfig::new(cfg.clone()), &rose, || panic!("closed")).is_err());
        assert!(!home.join("profiles/rose/state.db").exists());
        assert!(finish_published(&cfg, &agent).is_err());
        fs::write(&marker, "open").unwrap();
        fs::write(space.join("locked.json"), "{}").unwrap();
        assert!(runtime.ensure_session_for("locked", "lilas", None, false).is_err());
        assert!(delivery_root(&cfg, &agent).is_err());
        assert!(finish_published(&cfg, &agent).is_err());
        fs::remove_file(space.join("locked.json")).unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&root, &alias).unwrap();
        assert!(Creation::begin(&cfg, &agent, "lilas", false).is_err());
        assert!(!root.join("profiles").exists());
        fs::remove_file(&alias).unwrap();
        symlink(&home, &alias).unwrap();
        let mut clear = cfg.clone();
        let (other, _, _clear_db) = place(&root);
        clear.outbox.db_path = other.outbox.db_path;
        let mint = hub_agent(&clear, "mint", "Mint", "other");
        assert!(Creation::begin(&clear, &mint, "mint", false).is_err());
        assert!(!home.join("profiles/mint").exists());
        assert!(mark.exists());
        let verified = StateDb::sync_recovered(&delivery_root(&cfg, &agent).unwrap()).unwrap();
        assert_eq!(verified.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        finish_published(&cfg, &agent).unwrap();
        assert!(!mark.exists());
    }
    /// 23/12, public CI: « unsafe lab journal » lost a task's answer. SQLite deletes its journals all the time, and a file
    /// deleted between its lookup and its status has no link left.
    #[test]
    fn a_journal_deleted_while_we_look_is_only_gone() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let (path, journal, over) = (dir.path().join("state.db"), dir.path().join("state.db-journal"), AtomicBool::new(false));
        std::thread::scope(|threads| {
            threads.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    fs::write(&journal, "").unwrap();
                    fs::remove_file(&journal).unwrap();
                }
            });
            let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
            let seen = std::iter::repeat_with(|| check_journals(&path, false)).take_while(|_| std::time::Instant::now() < until);
            let refused = seen.filter(|ids| ids.is_err()).count();
            over.store(true, Ordering::Relaxed);
            assert_eq!(refused, 0);
        });
        fs::write(&journal, "").unwrap();
        fs::hard_link(&journal, dir.path().join("elsewhere")).unwrap();
        assert!(check_journals(&path, false).is_err(), "a second name is still refused");
    }
}
