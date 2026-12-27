use super::*;
use std::path::Path;

struct Repo {
    store: Store,
    dir: PathBuf,
    url: String,
}

impl Repo {
    async fn new(s: &TestSandbox) -> Self {
        let mut env = env(s);
        env.vars.extend([
            ("MAGPIE_BUN".into(), path().into_os_string()),
            ("GIT_ALLOW_PROTOCOL".into(), "file".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            (
                "GIT_CONFIG_GLOBAL".into(),
                s.path("gitconfig").into_os_string(),
            ),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ]);
        let mut rt = Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
        rt.sources.npm = "http://127.0.0.1:9".into();
        rt.sources.dist.clear();
        rt.sources.release.clear();
        rt.sources.github_api.clear();
        let mut store = Store::new(rt);
        store.registry = Some(store.runtime.sources.npm.clone());
        let dir = s.path("repo");
        fs::create_dir(&dir).unwrap();
        let url = format!("git+{}", url::Url::from_file_path(&dir).unwrap());
        let repo = Self { store, dir, url };
        repo.git(&repo.dir, &["init", "-b", "main"]).await;
        fs::write(
            repo.dir.join("package.json"),
            r#"{"name":"fixture-git","main":"index.js","version":"1.0.0"}"#,
        )
        .unwrap();
        repo
    }

    async fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self
            .store
            .runtime
            .env
            .command(Path::new("git"), dir)
            .args(["-c", "user.name=fixture", "-c", "user.email=test@localhost"])
            .args(args.iter().copied())
            .output(Duration::from_secs(15))
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    async fn commit(&self, value: &str) -> String {
        fs::write(
            self.dir.join("index.js"),
            format!("export default '{value}'"),
        )
        .unwrap();
        self.git(&self.dir, &["add", "."]).await;
        self.git(&self.dir, &["commit", "-m", value]).await;
        self.git(&self.dir, &["rev-parse", "HEAD"]).await
    }

    fn installed(&self, spec: &str, sha: &str, value: &str) {
        let dir = self.store.target(spec).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("index.js")).unwrap(),
            format!("export default '{value}'")
        );
        assert_eq!(self.store.git_commit(spec).as_deref(), Some(sha));
        let tag = dir.join(".bun-tag");
        let bytes = fs::read(&tag).unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap().trim(), sha);
        let lock =
            fs::read_to_string(self.store.runtime.env.root.join("plugins/bun.lock")).unwrap();
        assert!(
            lock.contains(&format!("\"fixture-git@{}#{sha}\"", self.url)),
            "{lock}"
        );
        fs::remove_file(&tag).unwrap();
        assert_eq!(self.store.git_commit(spec).as_deref(), Some(sha));
        fs::write(tag, bytes).unwrap();
        assert_eq!(self.store.read().unwrap().plugins[0].spec, spec);
    }
}

#[tokio::test]
async fn legacy_http_credentials_are_removed_before_bun() {
    let s = TestSandbox::new();
    let mut repo = Repo::new(&s).await;
    let dir = s.path("data/plugins");
    fs::create_dir_all(&dir).unwrap();
    // No external URL can be executed, even before the repair exists.
    repo.store
        .runtime
        .env
        .vars
        .push(("MAGPIE_BUN".into(), s.path("missing-bun").into_os_string()));
    let old = "git+https://user:fixture-value@repo.test/team/a.git";
    let clean = "git+https://repo.test/team/a.git";
    let ssh = "git+ssh://git@repo.test/team/a.git";
    let pj = dir.join("package.json");
    let lock = dir.join("bun.lock");
    let manifest =
        json!({"dependencies":{"a":format!("{old}#main"),"b":ssh,"c":"^1.0.0"},"private":true});
    fs::write(&pj, manifest.to_string()).unwrap();
    let before = format!(
        r#"{{"workspaces":{{"":{{"dependencies":{{"a":"{old}#main",}},}},}},"packages":{{"a":["a@{old}#0123456789abcdef",{{}}],"b":["b@{ssh}#0123456789abcdef",{{}}],}},}}"#
    );
    fs::write(&lock, &before).unwrap();
    let cache = s.path("cache/bun/install-cache");
    fs::create_dir_all(&cache).unwrap();
    for (name, origin) in [
        ("old.git", old),
        ("clean.git", clean),
        ("other.git", "git+https://other@repo.test/team/another.git"),
        ("ssh.git", ssh),
    ] {
        repo.git(&cache, &["init", "-q", "--bare", name]).await;
        repo.git(
            &cache.join(name),
            &["remote", "add", "origin", origin.trim_start_matches("git+")],
        )
        .await;
    }
    #[cfg(unix)]
    {
        let outside = s.path("outside.git");
        repo.git(s.home(), &["init", "-q", "--bare", "outside.git"])
            .await;
        repo.git(
            &outside,
            &["remote", "add", "origin", old.trim_start_matches("git+")],
        )
        .await;
        moepie_unit_tests::link(&outside, &cache.join("link.git"));
        let linked = cache.join("config-link.git");
        repo.git(&cache, &["init", "-q", "--bare", "config-link.git"])
            .await;
        fs::remove_file(linked.join("config")).unwrap();
        std::os::unix::fs::symlink(outside.join("config"), linked.join("config")).unwrap();
    }
    assert!(repo.store.add_exact("fixture").await.is_err());
    assert_eq!(
        fs::read_to_string(&pj).unwrap(),
        manifest.to_string().replace(old, clean)
    );
    assert_eq!(
        fs::read_to_string(&lock).unwrap(),
        before.replace(old, clean)
    );
    assert!(!cache.join("old.git").exists());
    for name in ["clean.git", "other.git", "ssh.git"] {
        assert!(cache.join(name).join("config").is_file());
    }
    #[cfg(unix)]
    {
        assert!(cache.join("link.git").is_symlink());
        assert!(cache.join("config-link.git/config").is_symlink());
        assert!(
            fs::read_to_string(s.path("outside.git/config"))
                .unwrap()
                .contains("fixture-value")
        );
        fs::remove_file(&lock).unwrap();
        fs::write(s.path("outside.lock"), &before).unwrap();
        std::os::unix::fs::symlink(s.path("outside.lock"), &lock).unwrap();
        fs::write(&pj, manifest.to_string()).unwrap();
        assert!(repo.store.add_exact("fixture").await.is_err());
        assert!(lock.is_symlink());
        assert_eq!(fs::read_to_string(s.path("outside.lock")).unwrap(), before);
        assert_eq!(fs::read_to_string(pj).unwrap(), manifest.to_string());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ssh_username_refreshes_only_an_exact_safe_origin() {
    let s = TestSandbox::new();
    let mut repo = Repo::new(&s).await;
    let a = repo.commit("a").await;
    let ssh = "ssh://git@repo.test/team/plugin.git";
    let spec = format!("git+{ssh}#main");
    assert_eq!(store::clean_spec(&spec).unwrap(), spec);
    // Git rewrites this one fixture URL to a local path. Only file transport is allowed.
    let origin = repo.url.trim_start_matches("git+");
    fs::write(
        s.path("gitconfig"),
        format!("[url \"{origin}\"]\n insteadOf = {ssh}\n"),
    )
    .unwrap();
    let cache = s.path("cache/bun/install-cache");
    fs::create_dir_all(&cache).unwrap();
    let bare = cache.join("fixture.git");
    repo.git(&cache, &["clone", "--bare", origin, "fixture.git"])
        .await;
    let dir = s.path("data/plugins");
    fs::create_dir_all(dir.join("node_modules/fixture-git")).unwrap();
    fs::write(
        dir.join("package.json"),
        json!({"dependencies":{"fixture-git":spec}}).to_string(),
    )
    .unwrap();
    fs::write(dir.join("node_modules/fixture-git/.bun-tag"), &a).unwrap();
    repo.store
        .change(|l| {
            l.plugins.push(store::Entry {
                spec: spec.clone(),
                ..Default::default()
            })
        })
        .unwrap();
    let b = repo.commit("b").await;
    let item = store::Waiting {
        spec,
        package: "fixture-git".into(),
        version: a.clone(),
        latest: b.clone(),
        git: true,
    };
    repo.intercept(&s, "echo update >> \"$HOME/attempts\"");
    for (url, extra) in [
        ("ssh://other@repo.test/team/plugin.git", ""),
        ("ssh://git@repo.test/team/Plugin.git", ""),
        ("ssh://git@repo.test/team/plugin", ""),
        (ssh, "[include]\n path = ignored"),
        (ssh, "[core]\n sshCommand = false"),
        (ssh, ""),
    ] {
        fs::write(
            bare.join("config"),
            format!("[core]\n bare = true\n[remote \"origin\"]\n url = {url}\n{extra}\n"),
        )
        .unwrap();
        let err = repo.store.update(&item).await.unwrap_err();
        assert!(
            err.to_string().contains("Git revision did not advance"),
            "{err}"
        );
        let attempts = fs::read_to_string(s.path("attempts")).unwrap();
        fs::remove_file(s.path("attempts")).unwrap();
        let exact = url == ssh && extra.is_empty();
        assert_eq!(attempts.lines().count(), if exact { 2 } else { 1 });
        assert_eq!(
            repo.git(&bare, &["rev-parse", "main"]).await,
            if exact { &b } else { &a }.as_str()
        );
    }
}

#[tokio::test]
async fn branch_updates_follow_the_installed_revision() {
    let s = TestSandbox::new();
    let repo = Repo::new(&s).await;
    let store = &repo.store;
    let a = repo.commit("a").await;
    let spec = format!("{}#main", repo.url);
    store.add_exact(&spec).await.unwrap();
    repo.installed(&spec, &a, "a");
    let b = repo.commit("b").await;
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let pending = store.check_updates(now, false).await.unwrap();
    assert!(pending.updated.is_empty());
    assert_eq!(pending.waiting.len(), 1);
    let item = &pending.waiting[0];
    assert!(item.git);
    assert_eq!(item.package, "fixture-git");
    assert_eq!(item.version, a);
    assert_eq!(item.latest, b);
    repo.installed(&spec, &a, "a");
    let result = store.update(item).await;
    assert!(
        result.is_ok(),
        "{result:?}, expected {b}, installed {:?}",
        store.git_commit(&spec)
    );
    repo.installed(&spec, &b, "b");
    assert!(
        store
            .check_updates(now, false)
            .await
            .unwrap()
            .waiting
            .is_empty()
    );

    repo.commit("c").await;
    let stale = store.check_updates(now, false).await.unwrap();
    let d = repo.commit("d").await;
    store.update(&stale.waiting[0]).await.unwrap();
    repo.installed(&spec, &d, "d");

    store
        .change(|l| l.plugins[0].auto_update = "on".into())
        .unwrap();
    let e = repo.commit("e").await;
    let busy = store.check_updates(now, true).await.unwrap();
    assert_eq!(busy.waiting[0].latest, e);
    assert!(busy.updated.is_empty());
    repo.installed(&spec, &d, "d");
    let history = store.check_updates(now, false).await.unwrap();
    assert!(history.waiting.is_empty());
    assert_eq!(history.updated.len(), 1);
    assert_eq!(history.updated[0].from, d);
    assert_eq!(history.updated[0].to, e);
    repo.installed(&spec, &e, "e");
}

#[tokio::test]
async fn fixed_commit_never_tracks_main() {
    let s = TestSandbox::new();
    let repo = Repo::new(&s).await;
    let a = repo.commit("a").await;
    let spec = format!("{}#{a}", repo.url);
    repo.store.add_exact(&spec).await.unwrap();
    repo.store
        .change(|l| l.plugins[0].auto_update = "on".into())
        .unwrap();
    let b = repo.commit("b").await;
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let state = repo.store.check_updates(now, false).await.unwrap();
    assert!(state.waiting.is_empty() && state.updated.is_empty());
    let stale = store::Waiting {
        spec: spec.clone(),
        package: "fixture-git".into(),
        git: true,
        version: a.clone(),
        latest: b,
    };
    assert_eq!(
        repo.store.update(&stale).await.unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    repo.installed(&spec, &a, "a");
}

#[test]
fn git_metadata_uses_only_the_packages_own_revision() {
    let s = TestSandbox::new();
    let store = Store::new(Runtime::new(env(&s), reqwest::Client::new()));
    let root = s.path("data/plugins");
    let dir = root.join("node_modules/fixture");
    fs::create_dir_all(&dir).unwrap();
    let spec = "github:owner/fixture";
    fs::write(
        root.join("package.json"),
        json!({"dependencies":{"fixture":spec}}).to_string(),
    )
    .unwrap();
    let lock = root.join("bun.lock");
    fs::write(
        &lock,
        r#"  "fixture": ["fixture@github:owner/fixture#c594984", {}, "owner-fixture-c594984"],"#,
    )
    .unwrap();
    let tag = dir.join(".bun-tag");
    fs::write(&tag, "owner-fixture-8fd2d9a\n").unwrap();
    assert_eq!(store.git_commit(spec).as_deref(), Some("8fd2d9a"));
    fs::write(&tag, "deadbeef-fixture-invalid").unwrap();
    assert_eq!(store.git_commit(spec).as_deref(), Some("c594984"));
    fs::write(lock, r#"  "fixture": ["fixture@github:owner/fixture#main", {"dependencies":{"other":"github:owner/other#1234567"}}],"#).unwrap();
    assert_eq!(store.git_commit(spec), None);
}

#[cfg(unix)]
impl Repo {
    // Interpose on the update only. Setup, resolution, fetch and installation
    // use the real Git repository and Bun in this same sandbox.
    fn intercept(&mut self, s: &TestSandbox, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = s.path("bun-update");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nset -eu\n[ \"$*\" = 'update --ignore-scripts fixture-git' ]\n{body}\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        self.store.runtime.env.vars.extend([
            ("MAGPIE_BUN".into(), script.into_os_string()),
            ("REAL_BUN".into(), path().into_os_string()),
        ]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn automatic_history_records_the_commit_installed_after_check() {
    let s = TestSandbox::new();
    let mut repo = Repo::new(&s).await;
    let a = repo.commit("a").await;
    let spec = repo.url.clone();
    repo.store.add_exact(&spec).await.unwrap();
    repo.store
        .change(|l| l.plugins[0].auto_update = "on".into())
        .unwrap();
    let b = repo.commit("b").await;
    let c = repo.commit("c").await;
    repo.git(&repo.dir, &["update-ref", "refs/heads/main", &b])
        .await;
    repo.intercept(
        &s,
        &format!(
            "git -C \"$HOME/repo\" update-ref refs/heads/main {c} {b}\nexec \"$REAL_BUN\" \"$@\""
        ),
    );
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let history = repo.store.check_updates(now, false).await.unwrap();
    assert_eq!(history.updated[0].from, a);
    assert_eq!(history.updated[0].to, c);
    repo.installed(&spec, &c, "c");
}

#[cfg(unix)]
#[tokio::test]
async fn stale_clone_is_refreshed_once_and_only_for_this_origin() {
    let s = TestSandbox::new();
    let mut repo = Repo::new(&s).await;
    let a = repo.commit("a").await;
    let spec = format!("{}#main", repo.url);
    repo.store.add_exact(&spec).await.unwrap();
    let cache = s.path("cache/bun/install-cache");
    let clone = fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "git"))
        .unwrap();
    let origin = repo.url.strip_prefix("git+").unwrap();
    repo.git(s.home(), &["clone", "--bare", origin, "outside.git"])
        .await;
    moepie_unit_tests::link(&s.path("outside.git"), &cache.join("linked.git"));
    let other = cache.join("other.git");
    repo.git(&cache, &["clone", "--bare", origin, "other.git"])
        .await;
    repo.git(
        &other,
        &["remote", "set-url", "origin", &format!("{origin}-other")],
    )
    .await;
    let b = repo.commit("b").await;
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let pending = repo.store.check_updates(now, false).await.unwrap();
    // Hide the only valid clone first so a directory-order accident can't
    // mask an attempted fetch into the unrelated repository or the link.
    repo.intercept(&s, "echo update >> \"$HOME/attempts\"");
    let hidden = s.path("parked.git");
    fs::rename(&clone, &hidden).unwrap();
    let err = repo.store.update(&pending.waiting[0]).await.unwrap_err();
    assert!(
        err.to_string().contains("Git revision did not advance"),
        "{err}"
    );
    assert_eq!(fs::read_to_string(s.path("attempts")).unwrap(), "update\n");
    fs::remove_file(s.path("attempts")).unwrap();
    fs::rename(hidden, &clone).unwrap();
    // Model a Bun that exits successfully while keeping the old lock twice.
    let err = repo.store.update(&pending.waiting[0]).await.unwrap_err();
    assert!(
        err.to_string().contains("Git revision did not advance"),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(s.path("attempts")).unwrap(),
        "update\nupdate\n"
    );
    assert_eq!(repo.git(&clone, &["rev-parse", "main"]).await, b);
    assert_eq!(repo.git(&other, &["rev-parse", "main"]).await, a);
    assert_eq!(
        repo.git(&s.path("outside.git"), &["rev-parse", "main"])
            .await,
        a
    );
    repo.installed(&spec, &a, "a");
    repo.intercept(&s, "if [ ! -f \"$HOME/retry\" ]; then touch \"$HOME/retry\"; exit 0; fi\nexec \"$REAL_BUN\" \"$@\"");
    repo.store.update(&pending.waiting[0]).await.unwrap();
    repo.installed(&spec, &b, "b");
}
