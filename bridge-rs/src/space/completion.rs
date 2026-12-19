//! Enable and explicit verification can issue a receipt, after checking the same view on both sides
//! of the unmount. This is a local consistency check, not a signature. The
//! private control folder and retained originals must remain under our control.
use super::{Moved, Settings, Space, MARKER};
use crate::beneath::{Dir, Kind, Stat, MAX_DEPTH};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReopenProof {
    originals: String,
    binding: String,
}

// The marker stays inside. Even two migrations of identical files get distinct views.
// Keep paths needed for checking the switch here, never a plaintext list of data files.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Marker {
    pub generation: String,
    pub config: String,
    pub old_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
}

pub(super) fn exclusive(dir: &Path) -> Result<Dir> {
    let root = Dir::open_exact(dir)?;
    root.try_lock_exclusive().context("another space operation is active")?;
    Ok(root)
}

fn current(root: &Dir, settings: &Settings) -> Result<()> {
    require_record(root, "space.json", &serde_json::to_vec_pretty(settings)?)
}

fn require_record(root: &Dir, path: &str, expected: &[u8]) -> Result<()> {
    // Require the full record we wrote. Serde defaults are for reading old
    // configurations, never for completing a partial receipt.
    let mut disk = Vec::new();
    root.open_file(Path::new(path))?.take(expected.len() as u64 + 1).read_to_end(&mut disk)?;
    ensure!(disk == expected, "space settings changed or incomplete");
    Ok(())
}

fn absent(root: &Dir, name: &str) -> Result<bool> {
    match root.stat(name.as_ref()) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
        Ok(_) => Ok(false),
    }
}

// Do not rescan and recursively remove whatever happens to be there later.
// Only visit names included in the verified inventory, through pinned parents.
struct Tree {
    stat: Stat,
    children: Vec<(OsString, Tree)>,
}

// One pass through the last private link only. An outside hard link must
// never have its contents or permissions changed. SSDs, snapshots and
// copy-on-write storage may retain previous physical blocks.
fn overwrite(parent: &Dir, name: &OsStr, st: Stat) -> Result<()> {
    let path = Path::new(name);
    let same = |file: &std::fs::File| -> Result<()> {
        let m = file.metadata()?;
        ensure!((m.dev(), m.ino(), m.len(), m.nlink()) == (st.dev, st.ino, st.size, 1), "original replaced");
        Ok(())
    };
    if st.mode & 0o200 == 0 {
        let file = parent.open_file(path)?;
        same(&file)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    let file = parent.open_for_update(path)?;
    same(&file)?;
    const ZERO: &[u8] = &[0; 128 * 1024];
    // Avoid allocating the holes of sparse files during cleanup.
    let mut block = (st.allocated < st.size).then(|| vec![0; 4096]);
    let chunk = block.as_ref().map_or(ZERO.len(), Vec::len);
    let mut offset = 0;
    while offset < st.size {
        let len = (st.size - offset).min(chunk as u64) as usize;
        if let Some(buf) = block.as_mut() {
            file.read_exact_at(&mut buf[..len], offset)?;
            if buf[..len] == ZERO[..len] {
                offset += len as u64;
                continue;
            }
        }
        file.write_all_at(&ZERO[..len], offset)?;
        offset += len as u64;
    }
    file.sync_data()?;
    ensure!(parent.stat(name)?.ino == st.ino, "original moved");
    Ok(())
}

impl Tree {
    fn remove(&self, parent: &Dir, name: &OsStr) -> Result<()> {
        let st = parent.stat(name)?;
        // Unlinking another hard link may already have changed ctime and nlink.
        ensure!(
            (st.dev, st.ino, st.kind, st.size, st.mtime, st.mtime_nsec)
                == (
                    self.stat.dev,
                    self.stat.ino,
                    self.stat.kind,
                    self.stat.size,
                    self.stat.mtime,
                    self.stat.mtime_nsec
                ),
            "retained entry changed"
        );
        if st.kind == Kind::Dir {
            let folder = parent.sub_one(name)?;
            ensure!(folder.stat_self()? == st, "retained folder replaced");
            if st.mode & 0o200 == 0 {
                folder.chmod(st.mode | 0o200)?;
            }
            for (child, tree) in &self.children {
                tree.remove(&folder, child)?;
            }
            ensure!(parent.stat(name)? == folder.stat_self()?, "retained folder moved");
            parent.rmdir(name)?;
        } else {
            if st.kind == Kind::File && st.nlink == 1 && st.size > 0 {
                overwrite(parent, name, st)?;
            }
            parent.unlink(name)?;
        }
        Ok(())
    }
}

// Hash bytes and names, including empty folders. Mount identities and metadata
// can change across a FUSE remount, so bind those only for retained originals.
// The live digest is compared inside enable only: later edits are legitimate.
fn inventory(dir: &Dir, dev: u64, depth: usize, physical: bool, hash: &mut Sha256) -> Result<Tree> {
    let here = dir.stat_self()?;
    ensure!(depth <= MAX_DEPTH && here.dev == dev, "unexpected space folder");
    let entries = dir.entries()?;
    let mut children = Vec::new();
    if physical {
        hash.update(serde_json::to_vec(&(here.dev, here.ino))?);
    }
    hash.update((entries.len() as u64).to_le_bytes());
    for (name, st) in entries {
        ensure!(st.dev == dev, "unexpected nested mount");
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        if physical {
            hash.update(serde_json::to_vec(&(st.ino, st.mode, st.size, st.mtime, st.mtime_nsec, st.ctime))?);
        }
        let mut tree = Tree { stat: st, children: Vec::new() };
        match st.kind {
            Kind::Dir => {
                hash.update(b"d");
                tree = inventory(&dir.sub_one(&name)?, dev, depth + 1, physical, hash)?;
                ensure!(tree.stat == st, "folder replaced");
            }
            Kind::File => {
                hash.update(b"f");
                let mut file = dir.open_file(Path::new(&name))?;
                let mut content = Sha256::new();
                ensure!(std::io::copy(&mut file, &mut content)? == st.size, "file changed");
                hash.update(content.finalize());
            }
            Kind::Link => {
                hash.update(b"l");
                hash.update(Sha256::digest(dir.read_link(&name)?.as_os_str().as_bytes()));
            }
            Kind::Other => bail!("unexpected special file in space"),
        }
        ensure!(dir.stat(&name)? == st, "entry changed");
        if physical {
            children.push((name, tree));
        }
    }
    ensure!(dir.stat_self()? == here, "folder changed");
    Ok(Tree { stat: here, children })
}

fn originals(space: &Space, root: &Dir) -> Result<(String, Tree)> {
    ensure!(root.real_path()? == space.dir, "space moved");
    // A bind mount can share st_dev with its parent. Reject even those mounts
    // before walking or removing anything under rollback.
    #[cfg(target_os = "linux")]
    {
        let path = space.rollback_dir();
        let wanted = path
            .to_str()
            .context("invalid rollback path")?
            .replace('\\', "\\134")
            .replace(' ', "\\040")
            .replace('\t', "\\011")
            .replace('\n', "\\012");
        let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
        for line in mounts.lines() {
            let mount = line.split(' ').nth(4).context("invalid mount information")?;
            ensure!(!Path::new(mount).starts_with(&wanted), "mount in retained originals");
        }
    }
    let mut hash = Sha256::new();
    let tree = inventory(&root.sub_one("rollback".as_ref())?, root.stat_self()?.dev, 0, true, &mut hash)?;
    Ok((hex::encode(hash.finalize()), tree))
}

fn binding(space: &Space, root: &Dir, marker: &[u8], originals: &str) -> Result<String> {
    let mut settings = space.settings.clone();
    settings.reopen_proof = None;
    let control = root.stat_self()?;
    let cipher = root.sub_one("cipher".as_ref())?.stat_self()?;
    let mut hash = Sha256::new();
    hash.update(b"bipagents/finish/v1");
    hash.update(serde_json::to_vec(&(settings, control.dev, control.ino, cipher.dev, cipher.ino, originals))?);
    let backend_config = if space.settings.backend == "fake" { "cipher/fake.conf" } else { "cipher/gocryptfs.conf" };
    for name in ["share", "keyservice.json", backend_config] {
        let mut file = root.open_file(Path::new(name))?;
        let mut digest = Sha256::new();
        ensure!(std::io::copy(&mut file, &mut digest)? > 0, "missing local key material");
        hash.update(digest.finalize());
    }
    hash.update(marker);
    Ok(hex::encode(hash.finalize()))
}

fn view(space: &Space, root: &Dir) -> Result<(Dir, Vec<u8>)> {
    let open = root.sub_one("open".as_ref())?;
    if space.settings.backend == "fake" {
        ensure!(std::env::var(super::FAKE_ENV).as_deref() == Ok("1"), "test backend disabled");
    } else {
        #[cfg(target_os = "linux")]
        ensure!(open.is_fuse()?, "space is not mounted");
        #[cfg(not(target_os = "linux"))]
        bail!("cannot verify space mount");
    }
    let mut bytes = Vec::new();
    open.open_file(Path::new(MARKER))?.take(65537).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "invalid space marker");
    Ok((open, bytes))
}

fn routes(space: &Space, root: &Dir, open: &Dir, bytes: &[u8], retained: bool) -> Result<()> {
    let marker: Marker = serde_json::from_slice(bytes)?;
    if let Some(digest) = &marker.archive {
        let copy = open.sub_one(archive_name(digest).as_ref())?;
        ensure!(logical_digest(&copy)? == *digest, "encrypted archive changed");
    }
    for item in &space.settings.items {
        open.sub_one(item.name.as_ref())?;
        ensure!(std::fs::read_link(&item.path)? == space.mount().join(&item.name), "space link changed");
    }
    ensure!(super::inside(Path::new(&marker.config), &space.mount().join("config")), "config moved");
    let config = crate::config::load_config(Some(&marker.config))?;
    ensure!(super::outside_paths(&config, &space.mount()).is_empty(), "config points outside the space");
    if let Some(old) = marker.old_data {
        let data = open.sub_one("data".as_ref())?;
        ensure!(Path::new(&config.data_dir()) == space.mount().join("data"), "data path changed");
        if retained {
            for (name, entry) in root.sub(Path::new("rollback/data"))?.entries()? {
                if entry.kind == Kind::Dir {
                    data.sub_one(&name)?;
                    ensure!(
                        std::fs::read_link(Path::new(&old).join(&name))? == space.mount().join("data").join(&name),
                        "data link changed"
                    );
                }
            }
        }
    }
    Ok(())
}

// The first observation stays on the stack. Neither a normal unlock nor a
// recovered settings file can promote a switch to verified.
pub(super) fn observe(space: &Space, root: &Dir, expected: &[u8], moved: &[Moved]) -> Result<(ReopenProof, String)> {
    current(root, &space.settings)?;
    let (open, bytes) = view(space, root)?;
    ensure!(bytes == expected, "unexpected space after opening");
    routes(space, root, &open, &bytes, true)?;
    let (originals, tree) = originals(space, root)?;
    // Every top-level original must belong to this enable's private move list.
    let mut count = 0;
    for (name, entry) in &tree.children {
        count += if name.as_os_str() == OsStr::new("data") { entry.children.len() } else { 1 };
    }
    ensure!(count == moved.len(), "unexpected retained entries");
    for entry in moved {
        let (parent, name) = root.parent_of(entry.saved.strip_prefix(&space.dir)?)?;
        let saved = parent.stat(&name)?;
        ensure!((saved.dev, saved.ino) == entry.identity, "original replaced");
    }
    let binding = binding(space, root, &bytes, &originals)?;
    let mut live = Sha256::new();
    inventory(&open, open.stat_self()?.dev, 0, false, &mut live)?;
    Ok((ReopenProof { originals, binding }, hex::encode(live.finalize())))
}

fn logical_digest(dir: &Dir) -> Result<String> {
    let mut hash = Sha256::new();
    inventory(dir, dir.stat_self()?.dev, 0, false, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

/// Compare before rewriting bridge.toml. The later reopen check alone would
/// accept a copy already damaged before the first observation.
pub(super) fn check_copy(from: &Path, to: &Path) -> Result<()> {
    fn fingerprint(path: &Path) -> Result<(Kind, String)> {
        let parent = Dir::open_exact(path.parent().context("missing copy parent")?)?;
        let name = path.file_name().context("missing copy name")?;
        let st = parent.stat(name)?;
        let digest = match st.kind {
            Kind::Dir => logical_digest(&parent.sub_one(name)?)?,
            Kind::Link => hex::encode(Sha256::digest(parent.read_link(name)?.as_os_str().as_bytes())),
            Kind::File => {
                let mut file = parent.open_file(Path::new(name))?;
                let mut hash = Sha256::new();
                ensure!(std::io::copy(&mut file, &mut hash)? == st.size, "file changed during copy");
                hex::encode(hash.finalize())
            }
            Kind::Other => bail!("unexpected special file in copy"),
        };
        ensure!(parent.stat(name)? == st, "copy changed during verification");
        Ok((st.kind, digest))
    }
    ensure!(fingerprint(from)? == fingerprint(to)?, "encrypted copy differs from its source");
    Ok(())
}

fn archive_name(digest: &str) -> String {
    format!(".bipagents-originals-{digest}")
}

// An old switch has no trusted move list. Preserve *all* retained bytes,
// including files edited or deleted from the live view since the switch.
// The marker binds the archive to the receipt, so finish rechecks it too.
pub async fn verify(
    space: &mut Space,
    config: &str,
    source: &dyn super::ShareSource,
    mounter: &dyn super::Mounter,
    exec: &super::Exec,
) -> Result<std::path::PathBuf> {
    let root = exclusive(&space.dir)?;
    current(&root, &space.settings)?;
    ensure!(
        space.settings.enabled
            && space.settings.v == 1
            && space.settings.reopen_proof.is_none()
            && space.settings.rollback.as_deref().map(Path::new) == Some(space.rollback_dir().as_path()),
        "expected unverified retained originals"
    );
    let (open, bytes) = view(space, &root)?;
    let mut marker: Marker = if bytes == b"BipAgents: this folder is the encrypted space, open.\n" {
        let old = crate::config::load_config(Some(config))?;
        let old_data = if !absent(&root.sub_one("rollback".as_ref())?, "data")? {
            let item = space.settings.items.iter().find(|item| item.name == "config").context("missing config")?;
            let relative = Path::new(config).strip_prefix(&item.path)?;
            let original = space.rollback_dir().join("config").join(relative);
            Some(crate::config::load_config(Some(original.to_str().context("invalid config path")?))?.data_dir())
        } else {
            None
        };
        ensure!(old.port == space.settings.door.port, "space door changed");
        Marker { generation: crate::py::token_urlsafe(32), config: config.into(), old_data, archive: None }
    } else {
        serde_json::from_slice(&bytes)?
    };
    routes(space, &root, &open, &serde_json::to_vec(&marker)?, true)?;
    let config = crate::config::load_config(Some(&marker.config))?;
    let addr = std::net::SocketAddr::new(config.host.parse().unwrap_or([127, 0, 0, 1].into()), config.port);
    ensure!(
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500)).is_err(),
        "stop the bridge first"
    );
    super::stop_units(space, exec).await?;
    let (originals, _) = originals(space, &root)?;
    let digest = logical_digest(&root.sub_one("rollback".as_ref())?)?;
    let name = archive_name(&digest);
    let archive = space.mount().join(&name);
    if absent(&open, &name)? {
        let temp = format!(".copy-{}", crate::py::token_hex(16));
        super::copy_tree(&space.rollback_dir(), &space.mount().join(&temp)).await?;
        ensure!(logical_digest(&open.sub_one(temp.as_ref())?)? == digest, "incomplete encrypted copy");
        open.rename_new(temp.as_ref(), name.as_ref())?;
    }
    marker.archive = Some(digest.clone());
    let expected = serde_json::to_vec(&marker)?;
    routes(space, &root, &open, &expected, true)?;
    open.write_file(MARKER.as_ref(), 0o600, None, |f| {
        f.write_all(&expected)?;
        f.sync_all()
    })?;
    drop(open);
    let check = || -> Result<_> {
        current(&root, &space.settings)?;
        let (live, bytes) = view(space, &root)?;
        ensure!(bytes == expected, "space marker changed");
        routes(space, &root, &live, &bytes, true)?;
        ensure!(self::originals(space, &root)?.0 == originals, "originals changed");
        ensure!(logical_digest(&root.sub_one("rollback".as_ref())?)? == digest, "archive no longer matches originals");
        Ok((binding(space, &root, &bytes, &originals)?, logical_digest(&live)?))
    };
    let before = check()?;
    mounter.unmount(&space.mount()).await?;
    super::require_closed(space)?;
    super::open_closed(space, source, mounter).await?;
    ensure!(check()? == before, "space changed during verification");
    let mut settings = space.settings.clone();
    settings.reopen_proof = Some(ReopenProof { originals, binding: before.0 });
    root.write_file("space.json".as_ref(), 0o600, None, |f| {
        f.write_all(&serde_json::to_vec_pretty(&settings)?)?;
        f.sync_all()
    })?;
    space.settings = settings;
    space.clear_locked();
    Ok(archive)
}

/// Discard only the verified plaintext originals. Overwriting is best effort on physical media.
pub fn finish(space: &mut Space) -> Result<()> {
    let root = exclusive(&space.dir)?;
    finish_locked(space, &root)
}

// Only disposal errors may be deferred. In particular, a changed live view
// or an invalid reopening receipt must still leave writers stopped.
#[derive(Debug)]
pub(super) struct CleanupPending;

impl std::fmt::Display for CleanupPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cleanup of retained originals failed")
    }
}

pub(super) fn finish_locked(space: &mut Space, root: &Dir) -> Result<()> {
    let Some(kept) = &space.settings.rollback else {
        ensure!(space.settings.reopen_proof.is_none() && absent(root, "rollback")?, "unexpected retained originals");
        return Ok(());
    };
    ensure!(
        space.settings.enabled && space.settings.v == 1 && Path::new(kept) == space.rollback_dir(),
        "unexpected location or state for retained originals"
    );
    let proof = space
        .settings
        .reopen_proof
        .as_ref()
        .context("reopening not verified; stop the bridge and run space verify first")?;
    current(root, &space.settings)?;
    let (open, bytes) = view(space, root)?;
    ensure!(binding(space, root, &bytes, &proof.originals)? == proof.binding, "stale reopening receipt");
    let retained = if absent(root, "rollback")? {
        None
    } else {
        let (digest, tree) = originals(space, root)?;
        ensure!(digest == proof.originals, "retained originals changed");
        Some(tree)
    };
    routes(space, root, &open, &bytes, retained.is_some())?;
    current(root, &space.settings)?;

    // Stage before removing anything. Publish only after removal. If the last
    // rename failed, retry the settings update with no tree to delete. Never
    // accept a partially removed or newly arrived tree on that retry.
    let mut done = space.settings.clone();
    done.rollback = None;
    done.reopen_proof = None;
    let body = serde_json::to_vec_pretty(&done)?;
    if let Some(tree) = retained {
        root.write_file("space.tmp".as_ref(), 0o600, None, |file| {
            file.write_all(&body)?;
            file.sync_all()
        }).context(CleanupPending)?;
        // The inventory may have taken a long time. Recheck the live view
        // and its local key material immediately before consuming the receipt.
        current(root, &space.settings)?;
        let (live, marker) = view(space, root)?;
        ensure!(live.stat_self()? == open.stat_self()? && marker == bytes, "open view changed");
        ensure!(binding(space, root, &marker, &proof.originals)? == proof.binding, "space changed");
        tree.remove(root, "rollback".as_ref()).context(CleanupPending)?;
    }
    // A missing tree alone could mean it was moved. Only the exact staged
    // record makes an interrupted final rename eligible for completion.
    require_record(root, "space.tmp", &body)?;
    ensure!(absent(root, "rollback")?, "unexpected retained originals");
    current(root, &space.settings)?;
    root.rename("space.tmp".as_ref(), root, "space.json".as_ref()).context(CleanupPending)?;
    space.settings = done;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn copy_check_rejects_equal_size_changes_and_missing_empty_folders() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (a, b) = (base.join("a"), base.join("b"));
        for folder in [&a, &b] {
            std::fs::create_dir_all(folder.join("empty")).unwrap();
            std::fs::write(folder.join("data"), b"abcd").unwrap();
        }
        super::check_copy(&a, &b).unwrap();
        std::fs::write(b.join("data"), b"bad!").unwrap();
        assert!(super::check_copy(&a, &b).is_err());
        std::fs::write(b.join("data"), b"abcd").unwrap();
        std::fs::remove_dir(b.join("empty")).unwrap();
        assert!(super::check_copy(&a, &b).is_err());
    }
}
