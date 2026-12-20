//! A container gets the FUSE view, never the underlying writable volume.
//! No request waits for approval. Even with direct I/O, enforce append on
//! the backing fd itself. Never forward client flags or trust a client offset.
use crate::authored_files::Outputs;
use crate::beneath::{Dir, Kind, Stat};
use fuser::*;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(super) struct Mount {
    session: Option<BackgroundSession>,
    namespace: Option<String>,
    pub path: PathBuf,
}

impl Mount {
    pub fn new(source: &Path, target: &Path, binary: &str, outputs: Outputs) -> io::Result<Self> {
        // The managed service has NoNewPrivileges. Its Podman namespace
        // already exists (ExecStartPre). Mount there without setuid or any
        // relaxation of the service or the container.
        let namespaced = unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) } == 1;
        let fs = View {
            namespaced,
            target: target.to_owned(),
            outputs,
            root: Dir::open_exact(source)?,
            next: 1,
            paths: HashMap::from([(1, PathBuf::new())]),
            files: HashMap::new(),
            dirs: HashMap::new(),
        };
        let mut mount = Self {
            session: None,
            namespace: None,
            path: tempfile::Builder::new().prefix("bip-view-").tempdir()?.keep(),
        };
        if namespaced {
            // The FUSE fd has to be opened in the mounting user namespace.
            // fusermount3 hands it to the bridge on its private socket.
            use rustix::net::{recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
            use std::os::{fd::OwnedFd, unix::net::UnixStream};
            let (rx, tx) = UnixStream::pair()?;
            let result = std::process::Command::new(binary)
                .args([
                    "unshare",
                    "/usr/bin/env",
                    "_FUSE_COMMFD=0",
                    "/usr/bin/fusermount3",
                    "-o",
                    "default_permissions,nosuid,nodev,fsname=bip-view",
                    "--",
                ])
                .arg(&mount.path)
                .stdin(OwnedFd::from(tx))
                .output()?;
            if !result.status.success() {
                return Err(io::Error::other(format!(
                    "Podman FUSE mount: {}",
                    String::from_utf8_lossy(&result.stderr)
                )));
            }
            mount.namespace = Some(binary.into());
            let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            recvmsg(rx, &mut [io::IoSliceMut::new(&mut [0])], &mut control, RecvFlags::CMSG_CLOEXEC)?;
            let device = control
                .drain()
                .find_map(|msg| match msg {
                    RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
                    _ => None,
                })
                .ok_or_else(|| io::Error::other("missing FUSE descriptor"))?;
            mount.session = Some(Session::from_fd(fs, device, SessionACL::RootAndOwner).spawn()?);
            return Ok(mount);
        }
        mount.session = Some(spawn_mount2(
            fs,
            &mount.path,
            &[
                MountOption::FSName("bip-view".into()),
                MountOption::NoDev,
                MountOption::NoSuid,
                MountOption::DefaultPermissions,
            ],
        )?);
        Ok(mount)
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        // Detach only the host mount. The bind in the private mount namespace
        // keeps the session alive until the container goes away.
        if let Some(binary) = self.namespace.take() {
            let _ = std::process::Command::new(binary)
                .args(["unshare", "/usr/bin/fusermount3", "-uz", "--"])
                .arg(&self.path)
                .output();
        }
        drop(self.session.take());
        let _ = std::fs::remove_dir(&self.path);
    }
}

enum Handle {
    Read(File),
    Output(File),
    Append(File),
}

impl Handle {
    fn file(&self) -> &File {
        match self {
            Self::Read(f) | Self::Output(f) | Self::Append(f) => f,
        }
    }
}

struct View {
    target: PathBuf,
    outputs: Outputs,
    namespaced: bool,
    root: Dir,
    next: u64,
    paths: HashMap<u64, PathBuf>,
    files: HashMap<u64, Handle>,
    dirs: HashMap<u64, Vec<(OsString, FileType)>>,
}

fn kind(st: &Stat) -> FileType {
    match st.kind {
        Kind::Dir => FileType::Directory,
        Kind::Link => FileType::Symlink,
        _ => FileType::RegularFile,
    }
}

fn attr(ino: u64, st: &Stat, namespaced: bool) -> FileAttr {
    let time = st.modified();
    FileAttr {
        ino,
        size: st.size,
        blocks: st.allocated / 512,
        atime: time,
        mtime: time,
        ctime: time,
        crtime: time,
        kind: kind(st),
        perm: (st.mode & 0o777) as u16,
        nlink: st.nlink as u32,
        uid: if namespaced { 0 } else { st.uid },
        gid: if namespaced { 0 } else { unsafe { libc::getegid() } },
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

fn errno(e: io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

impl View {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn path(&self, ino: u64) -> io::Result<&Path> {
        self.paths.get(&ino).map(PathBuf::as_path).ok_or_else(|| io::Error::from_raw_os_error(libc::ESTALE))
    }

    fn entry(&mut self, parent: u64, name: &OsStr) -> io::Result<FileAttr> {
        let path = self.path(parent)?;
        let st = self.root.sub(path)?.stat(name)?;
        let child = path.join(name);
        let ino = self.id();
        self.paths.insert(ino, child);
        Ok(attr(ino, &st, self.namespaced))
    }

    fn keep(&mut self, file: Handle) -> u64 {
        let id = self.id();
        self.files.insert(id, file);
        id
    }

    fn file(&self, fh: u64) -> io::Result<&File> {
        self.files.get(&fh).map(Handle::file).ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))
    }
}

fn denied() -> io::Error {
    io::Error::from_raw_os_error(libc::EPERM)
}

impl View {
    fn require_output(&self, st: Stat) -> io::Result<()> {
        self.outputs.owns(st).then_some(()).ok_or_else(denied)
    }

    fn require_removable(&self, parent: &Dir, path: &Path, st: Stat) -> io::Result<()> {
        self.require_output(st)?;
        if st.kind == Kind::File && self.outputs.delivered(&self.target.join(path), parent, path.file_name().ok_or_else(denied)?)? {
            return Err(denied());
        }
        Ok(())
    }

    // Creating or removing a child changes a directory's revision too.
    fn edit<T>(&self, dir: &Dir, change: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let own = self.outputs.owns(dir.stat_self()?);
        let value = change()?;
        if own {
            self.outputs.record(dir.stat_self()?)?;
        }
        Ok(value)
    }

    fn remove(&self, parent: u64, name: &OsStr, directory: bool) -> io::Result<()> {
        let dir = self.root.sub(self.path(parent)?)?;
        let st = dir.stat(name)?;
        self.require_removable(&dir, &self.path(parent)?.join(name), st)?;
        self.edit(&dir, || if directory { dir.rmdir(name) } else { dir.unlink(name) })?;
        self.outputs.forget(st);
        Ok(())
    }

    fn move_output(&mut self, parent: u64, name: &OsStr, dest: u64, new: &OsStr, flags: u32) -> io::Result<()> {
        if flags & !libc::RENAME_NOREPLACE != 0 { return Err(denied()); }
        let from = self.path(parent)?.join(name);
        let to = self.path(dest)?.join(new);
        let a = self.root.sub(self.path(parent)?)?;
        let b = self.root.sub(self.path(dest)?)?;
        let st = a.stat(name)?;
        self.require_removable(&a, &from, st)?;
        // Do not move a tree containing somebody else's files.
        if st.kind == Kind::Dir {
            self.check_tree(&a.sub_one(name)?, &from, &mut 4096)?;
        }
        let replaced = match b.stat(new) {
            Ok(_) if flags != 0 => return Err(io::Error::from_raw_os_error(libc::EEXIST)),
            Ok(other) => { self.require_output(other)?; Some(other) }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        self.edit(&a, || self.edit(&b, || {
            if a.stat(name)? != st { return Err(denied()); }
            if let Some(old) = replaced {
                if b.stat(new)? != old { return Err(denied()); }
                a.rename(name, &b, new)?;
                self.outputs.forget(old);
                Ok(())
            } else {
                a.rename_exclusive(name, &b, new)
            }
        }))?;
        let moved = b.stat(new)?;
        if (st.dev, st.ino) != (moved.dev, moved.ino) { return Err(denied()); }
        self.outputs.record(moved)?;
        for path in self.paths.values_mut() {
            if let Ok(tail) = path.strip_prefix(&from) { *path = to.join(tail); }
        }
        Ok(())
    }

    fn check_tree(&self, dir: &Dir, path: &Path, left: &mut usize) -> io::Result<()> {
        let (entries, more) = dir.entries_at_most(*left)?;
        if more { return Err(denied()); }
        *left -= entries.len();
        for (name, st) in entries {
            let child = path.join(&name);
            self.require_removable(dir, &child, st)?;
            if st.kind == Kind::Dir { self.check_tree(&dir.sub_one(&name)?, &child, left)?; }
        }
        Ok(())
    }
}

fn done(result: io::Result<()>, reply: ReplyEmpty) {
    match result {
        Ok(()) => reply.ok(),
        Err(e) => reply.error(errno(e)),
    }
}

impl Filesystem for View {
    fn lookup(&mut self, _: &Request, parent: u64, name: &OsStr, reply: ReplyEntry) {
        match self.entry(parent, name) {
            Ok(a) => reply.entry(&Duration::from_millis(250), &a, 0),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn forget(&mut self, _: &Request, ino: u64, _: u64) {
        if ino != 1 {
            self.paths.remove(&ino);
        }
    }

    fn getattr(&mut self, _: &Request, ino: u64, _: Option<u64>, reply: ReplyAttr) {
        let st = self.path(ino).and_then(|path| {
            if ino == 1 {
                return self.root.stat_self();
            }
            let (dir, name) = self.root.parent_of(path)?;
            dir.stat(&name)
        });
        match st {
            Ok(s) => reply.attr(&Duration::ZERO, &attr(ino, &s, self.namespaced)),
            Err(e) => reply.error(errno(e)),
        }
    }

    // Return the link text. Only the container resolves it, so an absolute
    // target still belongs to the container's filesystem namespace.
    fn readlink(&mut self, _: &Request, ino: u64, reply: ReplyData) {
        use std::os::unix::ffi::OsStrExt;
        match self.path(ino).and_then(|path| {
            let (dir, name) = self.root.parent_of(path)?;
            dir.read_link(&name)
        }) {
            Ok(path) => reply.data(path.as_os_str().as_bytes()),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn opendir(&mut self, _: &Request, ino: u64, _: i32, reply: ReplyOpen) {
        let entries = self.path(ino).and_then(|p| self.root.sub(p)?.entries());
        match entries {
            Ok(list) => {
                let fh = self.id();
                let mut entries = vec![(".".into(), FileType::Directory), ("..".into(), FileType::Directory)];
                entries.extend(list.into_iter().map(|(name, st)| (name, kind(&st))));
                self.dirs.insert(fh, entries);
                reply.opened(fh, 0)
            }
            Err(e) => reply.error(errno(e)),
        }
    }

    fn readdir(&mut self, _: &Request, _: u64, fh: u64, offset: i64, mut reply: ReplyDirectory) {
        let Some(list) = self.dirs.get(&fh) else { return reply.error(libc::EBADF) };
        for (i, (name, ty)) in list.iter().enumerate().skip(offset as usize) {
            if reply.add(u64::MAX, i as i64 + 1, *ty, name) {
                break;
            }
        }
        reply.ok()
    }

    fn releasedir(&mut self, _: &Request, _: u64, fh: u64, _: i32, reply: ReplyEmpty) {
        self.dirs.remove(&fh);
        reply.ok()
    }

    fn mkdir(&mut self, _: &Request, parent: u64, name: &OsStr, mode: u32, _: u32, reply: ReplyEntry) {
        let made = self.path(parent).and_then(|p| {
            let dir = self.root.sub(p)?;
            self.edit(&dir, || dir.mkdir(name, mode & 0o777))?;
            self.outputs.record(dir.sub_one(name)?.stat_self()?)
        });
        match made.and_then(|_| self.entry(parent, name)) {
            Ok(a) => reply.entry(&Duration::from_millis(250), &a, 0),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn create(&mut self, _: &Request, parent: u64, name: &OsStr, mode: u32, _: u32, _: i32, reply: ReplyCreate) {
        let new = self.path(parent).and_then(|p| {
            use std::os::unix::fs::PermissionsExt;
            let dir = self.root.sub(p)?;
            let f = self.edit(&dir, || dir.create_new(name))?;
            f.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))?;
            self.outputs.record(Stat::file(&f)?)?;
            Ok(f)
        });
        match new.and_then(|f| Ok((self.entry(parent, name)?, f))) {
            Ok((a, f)) => {
                reply.created(&Duration::from_millis(250), &a, 0, self.keep(Handle::Output(f)), consts::FOPEN_DIRECT_IO)
            }
            Err(e) => reply.error(errno(e)),
        }
    }

    fn open(&mut self, _: &Request, ino: u64, flags: i32, reply: ReplyOpen) {
        let handle = self.path(ino).and_then(|path| {
            if flags & (libc::O_ACCMODE | libc::O_TRUNC) == libc::O_RDONLY {
                return self.root.open_file(path).map(Handle::Read);
            }
            let f = self.root.open_for_update(path)?;
            if self.outputs.owns(Stat::file(&f)?) {
                if flags & libc::O_TRUNC != 0 {
                    f.set_len(0)?;
                    self.outputs.record(Stat::file(&f)?)?;
                }
                Ok(Handle::Output(f))
            } else if flags & libc::O_APPEND != 0 && flags & libc::O_TRUNC == 0 {
                self.root.open_append(path).map(Handle::Append)
            } else {
                Err(denied())
            }
        });
        match handle {
            Ok(h) => {
                let flags = if matches!(h, Handle::Read(_)) { 0 } else { consts::FOPEN_DIRECT_IO };
                reply.opened(self.keep(h), flags)
            }
            Err(e) => reply.error(errno(e)),
        }
    }

    fn read(&mut self, _: &Request, _: u64, fh: u64, offset: i64, size: u32, _: i32, _: Option<u64>, reply: ReplyData) {
        let mut buf = vec![0; size as usize];
        match self.file(fh).and_then(|f| f.read_at(&mut buf, offset as u64)) {
            Ok(n) => reply.data(&buf[..n]),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn write(
        &mut self,
        _: &Request,
        _: u64,
        fh: u64,
        offset: i64,
        data: &[u8],
        _: u32,
        _: i32,
        _: Option<u64>,
        reply: ReplyWrite,
    ) {
        let write = match self.files.get_mut(&fh) {
            Some(Handle::Output(f)) => (|| {
                // Check the open descriptor again, even if the program kept
                // it across another application editing the file.
                let st = Stat::file(f)?;
                if st.nlink != 0 && !self.outputs.owns(st) { return Err(denied()); }
                let n = f.write_at(data, offset as u64)?;
                if st.nlink != 0 { self.outputs.record(Stat::file(f)?)?; }
                Ok(n)
            })(),
            Some(Handle::Append(f)) => f.write(data),
            _ => return reply.error(libc::EBADF),
        };
        match write {
            Ok(n) => reply.written(n as u32),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn fsync(&mut self, _: &Request, _: u64, fh: u64, _: bool, reply: ReplyEmpty) {
        match self.file(fh).and_then(File::sync_all) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn release(&mut self, _: &Request, _: u64, fh: u64, _: i32, _: Option<u64>, _: bool, reply: ReplyEmpty) {
        self.files.remove(&fh);
        reply.ok()
    }

    fn unlink(&mut self, _: &Request, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        done(self.remove(parent, name, false), reply)
    }

    fn rmdir(&mut self, _: &Request, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        done(self.remove(parent, name, true), reply)
    }

    fn rename(&mut self, _: &Request, parent: u64, name: &OsStr, dest: u64, new: &OsStr, flags: u32, reply: ReplyEmpty) {
        done(self.move_output(parent, name, dest, new, flags), reply)
    }

    fn setattr(
        &mut self, _: &Request, ino: u64, mode: Option<u32>, uid: Option<u32>, gid: Option<u32>, size: Option<u64>,
        atime: Option<TimeOrNow>, mtime: Option<TimeOrNow>, _: Option<SystemTime>, fh: Option<u64>,
        _: Option<SystemTime>, _: Option<SystemTime>, _: Option<SystemTime>, _: Option<u32>, reply: ReplyAttr,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let change = || -> io::Result<Stat> {
            let f = if let Some(h) = fh {
                self.file(h)?.try_clone()?
            } else {
                let path = self.path(ino)?;
                if size.is_some() {
                    self.root.open_for_update(path)?
                } else {
                    self.root.open_file(path).or_else(|_| self.root.sub(path).map(Dir::into_file))?
                }
            };
            let st = Stat::file(&f)?;
            self.require_output(st)?;
            let a = attr(ino, &st, self.namespaced);
            if uid.is_some_and(|id| id != a.uid) || gid.is_some_and(|id| id != a.gid) { return Err(denied()); }
            if let Some(len) = size { f.set_len(len)?; }
            if let Some(bits) = mode { f.set_permissions(std::fs::Permissions::from_mode(bits & 0o777))?; }
            let when = |value| match value {
                TimeOrNow::SpecificTime(t) => t,
                TimeOrNow::Now => SystemTime::now(),
            };
            if atime.is_some() || mtime.is_some() {
                let mut times = std::fs::FileTimes::new();
                if let Some(t) = atime { times = times.set_accessed(when(t)); }
                if let Some(t) = mtime { times = times.set_modified(when(t)); }
                f.set_times(times)?;
            }
            let st = Stat::file(&f)?;
            self.outputs.record(st)?;
            Ok(st)
        };
        match change() {
            Ok(st) => reply.attr(&Duration::ZERO, &attr(ino, &st, self.namespaced)),
            Err(e) => reply.error(errno(e)),
        }
    }
}
