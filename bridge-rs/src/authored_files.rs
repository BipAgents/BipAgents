//! A program may keep editing its own output. The record is outside the
//! sandbox, keyed by agent and inode. Even restoring the old modification
//! time after an external edit does not restore the kernel's change time.
use crate::beneath::{Kind, Stat};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct Outputs(PathBuf);

impl Outputs {
    pub fn new(data: &Path, agent: &str) -> Self {
        Self(data.join("mounted-outputs").join(hex::encode(agent)))
    }

    fn marker(&self, st: Stat) -> PathBuf {
        self.0.join(format!("{}-{}", st.dev, st.ino))
    }

    fn revision(st: Stat) -> String {
        format!("{:?}:{}:{}:{}:{}:{}", st.kind, st.ctime, st.ctime_nsec, st.mtime, st.mtime_nsec, st.size)
    }

    pub fn owns(&self, st: Stat) -> bool {
        (st.kind == Kind::Dir || (st.kind == Kind::File && st.nlink == 1))
            && std::fs::read_to_string(self.marker(st)).is_ok_and(|v| v == Self::revision(st))
    }

    pub fn record(&self, st: Stat) -> io::Result<()> {
        std::fs::create_dir_all(&self.0)?;
        // A missing or partial record never authorizes a different revision.
        std::fs::write(self.marker(st), Self::revision(st))
    }

    #[cfg(target_os = "linux")]
    pub fn forget(&self, st: Stat) {
        let _ = std::fs::remove_file(self.marker(st));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_recorded_agent_and_revision_can_edit_again() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("draft");
        let alias = tmp.path().join("link");
        let outputs = Outputs::new(tmp.path(), "author");
        fs::write(&file, "draft").unwrap();
        let revision = || Stat::file(&fs::File::open(&file).unwrap()).unwrap();
        let original = revision();
        assert!(!outputs.owns(original));
        outputs.record(original).unwrap();
        assert!(Outputs::new(tmp.path(), "author").owns(revision()));
        assert!(!Outputs::new(tmp.path(), "reader").owns(revision()));
        fs::hard_link(&file, &alias).unwrap();
        assert!(!outputs.owns(revision()));
        fs::remove_file(alias).unwrap();
        // Some temporary filesystems only advance ctime once per clock tick.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&file, "other").unwrap();
        fs::File::open(&file).unwrap().set_modified(original.modified()).unwrap();
        assert!(!outputs.owns(revision()));
        fs::rename(&file, tmp.path().join("archive")).unwrap();
        fs::write(&file, "draft").unwrap();
        assert!(!outputs.owns(revision()));
    }
}
