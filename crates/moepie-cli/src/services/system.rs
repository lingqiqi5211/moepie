//! Only accessed by the installed binary. Program names, registry operations
//! and command arguments are separate from all user-supplied values.
use super::{Actions, Mode, Registry, Reply};
use crate::{
    Paths, serve,
    startup::{Console, Installation},
};
use moepie_core::{fs_store, migrate::SystemHost, proc::Command as Tool};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub struct System<'a> {
    pub paths: &'a Paths,
}

impl System<'_> {
    /// Never persist command lines, environment values or error text from a child.
    pub fn login_failure(&self, root: &Path, err: &io::Error) -> io::Result<()> {
        if crate::output::is_signal(err) {
            return Ok(());
        }
        let user = super::User {
            paths: self.paths,
            root,
            os: super::Os::Windows,
            ops: self,
        };
        user.validate()?;
        let dir = user.cache();
        self.directory(&dir)?;
        let path = dir.join("serve.log");
        check(&path)?;
        let record = format!(
            "Background gateway failed ({:?}). Run moepie serve for details.\n",
            err.kind()
        );
        fs_store::append_private(&path, record.as_bytes())
    }
}

fn check(path: &Path) -> io::Result<()> {
    let invalid = || io::Error::other("unsafe service or removal path");
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|p| p == Component::ParentDir)
    {
        return Err(invalid());
    }
    for part in path.ancestors() {
        match fs::symlink_metadata(part) {
            Ok(meta) => {
                if meta.is_symlink() {
                    return Err(invalid());
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(invalid());
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn execute(tool: Tool, limit: Duration) -> io::Result<Reply> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(tool.output(limit))?;
    Ok(Reply {
        success: result.status.success(),
        code: result.status.code(),
        text: String::from_utf8(result.stdout).map_err(io::Error::other)?,
    })
}

fn remove_contents(root: &Path) -> io::Result<bool> {
    let mut library = false;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if super::Os::current().same(Path::new(&name), Path::new(".moepie-runtime")) {
            continue;
        }
        if name.eq_ignore_ascii_case(std::ffi::OsStr::new("library")) {
            library = true;
            continue;
        }
        let path = entry.path();
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // Directory reparse points (including junctions) need RemoveDirectory.
            let attributes = fs::symlink_metadata(&path)?.file_attributes();
            if attributes & 0x410 == 0x410 {
                fs::remove_dir(path)?;
                continue;
            }
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(library)
}

impl Actions for System<'_> {
    fn read(&self, path: &Path) -> io::Result<Option<String>> {
        #[cfg(unix)]
        if ["moepie.service", "magpie.service"]
            .iter()
            .any(|name| path == self.paths.config.join("systemd/user").join(name))
        {
            check(path.parent().expect("service directory"))?;
            if fs::read_link(path).is_ok_and(|link| link.as_os_str() == "/dev/null") {
                return Ok(None);
            }
        }
        check(path)?;
        fs_store::read(path)?
            .map(|v| String::from_utf8(v).map_err(io::Error::other))
            .transpose()
    }
    fn search_path(&self) -> Option<std::ffi::OsString> {
        std::env::var_os("PATH")
    }
    fn executable(&self, path: &Path) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Ok(fs::metadata(path)?.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        {
            Ok(path.is_file())
        }
    }
    fn validate_tls(&self, files: moepie_server::tls::Files) -> io::Result<()> {
        moepie_server::tls::Tls::load(files)
            .map(drop)
            .map_err(io::Error::other)
    }
    fn directory(&self, path: &Path) -> io::Result<()> {
        check(path)?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(path)
    }
    fn write(&self, path: &Path, text: &str, mode: Mode) -> io::Result<()> {
        check(path)?;
        self.directory(path.parent().ok_or_else(|| io::Error::other("no parent"))?)?;
        fs_store::write_atomic(path, text.as_bytes(), fs_store::Access::Private)?;
        if mode == Mode::Executable {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            }
        }
        Ok(())
    }
    fn sync_parent(&self, path: &Path) -> io::Result<()> {
        let parent = path.parent().ok_or_else(|| io::Error::other("no parent"))?;
        check(parent)?;
        fs::File::open(parent)?.sync_all()
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        check(path)?;
        match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            v => v,
        }
    }
    #[cfg(windows)]
    fn registry(&self, name: &str, op: Registry<'_>) -> io::Result<String> {
        if !matches!(name, "magpie" | "moepie") {
            return Err(io::Error::other("invalid startup name"));
        }
        let (action, value) = match op {
            Registry::Read => ("read", ""),
            Registry::ReadStored => ("stored", ""),
            Registry::Set(cmd) => ("write", cmd),
            Registry::Remove => ("remove", ""),
            Registry::Cleanup(exe) => (
                "cleanup",
                exe.to_str()
                    .ok_or_else(|| io::Error::other("invalid executable"))?,
            ),
        };
        let tool =
            crate::platform::powershell(&crate::platform::system_root()?, include_str!("run.ps1"))
                .env("M_NAME", name)
                .env("M_ACTION", action)
                .env("M_VALUE", value);
        execute(tool, Duration::from_secs(45))?.require()
    }
    #[cfg(not(windows))]
    fn registry(&self, _: &str, _: Registry<'_>) -> io::Result<String> {
        Err(io::ErrorKind::Unsupported.into())
    }
    #[cfg(not(unix))]
    fn timed_command(&self, _: &str, _: &[&str], _: Duration) -> io::Result<Reply> {
        Err(io::ErrorKind::Unsupported.into())
    }
    #[cfg(unix)]
    fn timed_command(&self, program: &str, args: &[&str], limit: Duration) -> io::Result<Reply> {
        let exe = SystemHost::service_tool(program, |path| {
            path.is_file() && self.executable(path).unwrap_or(false)
        })
        .map_err(|_| io::Error::other("Service tool not found in system directories."))?;
        execute(
            Tool::new(exe)
                .args(args)
                .env("HOME", &self.paths.home)
                .env("XDG_CONFIG_HOME", &self.paths.config),
            limit,
        )
    }
    fn gateway(&self, root: &Path, wait: Duration) -> io::Result<Option<u32>> {
        let addr = serve::variables("MAGPIE_ADDR")?;
        let at = serve::service_addr(&addr, root)?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let end = tokio::time::Instant::now() + wait;
            loop {
                if let Ok(pid) = moepie_server::serve::service_pid(at).await {
                    return Ok(Some(pid.unwrap_or(0)));
                }
                if tokio::time::Instant::now() >= end {
                    return Ok(None);
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
    }
    fn leased(&self, root: &Path) -> io::Result<bool> {
        self.paths
            .environment()
            .and_then(|env| env.leased(root))
            .map_err(io::Error::other)
    }
    fn exclusive<'a>(
        &'a self,
        root: &'a Path,
        folders: &'a [PathBuf],
        wait: Duration,
    ) -> io::Result<super::Erase<'a>> {
        let env = self.paths.environment().map_err(io::Error::other)?;
        let host = SystemHost {
            paths: &env,
            #[cfg(windows)]
            system_root: crate::platform::system_root()?,
        };
        let app = Installation {
            paths: &env,
            host: &host,
            progress: &Console,
            steps: &[],
        };
        let os = super::Os::current();
        let user = super::User {
            paths: self.paths,
            root,
            os,
            ops: self,
        };
        let validate = move || {
            if self.paths.data_root()? != root {
                return Err(io::Error::other("Data directory changed."));
            }
            let plan = super::uninstall::checked(&user, folders)?;
            for path in &plan {
                check(path)?;
            }
            Ok::<_, io::Error>(plan)
        };
        validate()?;
        let deadline = std::time::Instant::now() + wait;
        let exclusive = if root.try_exists()? {
            loop {
                match app.migration().offline(&env, root) {
                    Ok(locks) => break Some(locks),
                    Err(moepie_core::migrate::Error::Busy)
                        if std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(e) => return Err(io::Error::other(e)),
                }
            }
        } else {
            None
        };
        Ok(Box::new(move || {
            let plan = validate()?;
            for path in &plan {
                if !os.same(path, root) && path.try_exists()? {
                    check(path)?;
                    fs::remove_dir_all(path)?;
                }
            }
            // Never erase a directory created after the confirmation.
            if let Some((_sibling, gate)) = exclusive {
                check(root)?;
                let library = remove_contents(root)?;
                drop(gate);
                let runtime = root.join(".moepie-runtime");
                if runtime.try_exists()? {
                    check(&runtime)?;
                    fs::remove_dir_all(runtime)?;
                }
                if !library {
                    fs::remove_dir(root)?;
                }
            }
            Ok(())
        }))
    }
}
