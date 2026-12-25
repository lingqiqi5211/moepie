//! Synthetic folders, a host that only counts, and storage faults on demand.
#![allow(dead_code, clippy::type_complexity)]
use moepie_core::migrate::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub fn fixture(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let e = entry.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            fixture(&e.path(), &dest)
        } else {
            fs::copy(e.path(), dest).unwrap();
        }
    }
}

pub fn sandbox(name: &str) -> (tempfile::TempDir, Environment) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let env = Environment {
        home: root.join("home"),
        app_data: root.join("app"),
        beside: root.join("bin"),
        config: root.join("xdg"),
        docker: (name == "docker").then(|| root.join("config")),
    };
    let dest = match name {
        "portable" => env.beside.clone(),
        "docker" => root.into(),
        "old-name" => env.config.clone(),
        _ => env.config.join("moepie"),
    };
    fixture(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures/legacy")
            .join(name),
        &dest,
    );
    (tmp, env)
}

#[derive(Default)]
pub struct Control {
    pub events: RefCell<Vec<&'static str>>,
    pub stages: RefCell<Vec<Stage>>,
    pub bytes: RefCell<Vec<(u64, u64)>>,
    pub fail_at: Cell<usize>,
    pub crash: Cell<bool>,
    pub crash_on_rename: Cell<usize>,
    pub stopped: Cell<bool>,
    pub full: Cell<bool>,
    pub busy: Cell<bool>,
}
impl Control {
    pub fn job<'a>(&'a self, source: &'a Environment) -> Migration<'a> {
        Migration {
            source,
            host: self,
            progress: self,
            credentials: None,
            steps: &[],
        }
    }
}
impl Host for Control {
    fn available(&self, _: &Path) -> Result<u64> {
        Ok(if self.full.get() { 0 } else { u64::MAX })
    }
    fn startup(&self, _: &Path, v: Version) -> Result<Vec<u8>> {
        Ok(vec![v as u8])
    }
    fn stop(&self, _: &Path, v: Version, saved: &[u8], limit: Duration) -> Result<()> {
        assert_eq!(limit, Duration::from_secs(30));
        assert_eq!(saved, &[v as u8]);
        self.stopped.set(true);
        if self.busy.get() {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn restore(&self, _: &Path, v: Version, saved: &[u8]) -> Result<()> {
        assert_eq!(saved, &[v as u8]);
        self.stopped.set(v != Version::Legacy);
        Ok(())
    }
}
impl Progress for Control {
    fn stage(&self, s: Stage) {
        self.stages.borrow_mut().push(s)
    }
    fn usage(&self, b: u64, t: u64) {
        self.bytes.borrow_mut().push((b, t))
    }
    fn checkpoint(&self, name: &'static str) -> Result<()> {
        self.events.borrow_mut().push(name);
        if name == "rename.after" && self.crash_on_rename.get() > 0 {
            self.crash_on_rename.set(self.crash_on_rename.get() - 1);
            assert_ne!(self.crash_on_rename.get(), 0, "power loss after rename");
        }
        if self.events.borrow().len() == self.fail_at.get() {
            if self.crash.get() {
                // Like a kill: nothing unwinds, no lock, database or file is
                // closed in order.
                std::process::exit(CRASHED);
            }
            return Err(Error::Storage);
        }
        Ok(())
    }
}

pub const CRASHED: i32 = 86;

pub type Image = BTreeMap<PathBuf, (Option<Vec<u8>>, fs::Permissions)>;
pub fn image(root: &Path) -> Image {
    let mut paths = vec![PathBuf::new()];
    let mut files = Image::new();
    while let Some(rel) = paths.pop() {
        let path = root.join(&rel);
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&path).unwrap();
            let target = target.to_str().unwrap().as_bytes().to_vec();
            files.insert(rel, (Some(target), meta.permissions()));
            continue;
        }
        if meta.is_dir() {
            for e in fs::read_dir(&path).unwrap() {
                paths.push(rel.join(e.unwrap().file_name()));
            }
        }
        files.insert(
            rel,
            (
                meta.is_file().then(|| fs::read(path).unwrap()),
                meta.permissions(),
            ),
        );
    }
    files
}
pub fn sibling(root: &Path, name: &str) -> PathBuf {
    fs::read_dir(root.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with(name))
        .unwrap()
}
pub fn json(path: PathBuf) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
