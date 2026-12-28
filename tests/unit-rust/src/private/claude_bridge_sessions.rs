use super::*;
use crate::{
    claude_bridge::{ChildProxy, Mode},
    session::SessionKey,
};
use futures_util::future::BoxFuture;
use moepie_core::{
    accounts::{AccountKey, claude::Cli},
    logins,
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

struct UnusedProxy;

impl Proxy for UnusedProxy {
    fn resolve<'a>(
        &'a self,
        _: &'a Run,
    ) -> BoxFuture<'a, Result<Box<dyn ChildProxy>, logins::Error>> {
        panic!("a saved turn never resolves a proxy");
    }
}

fn invocation() -> Invocation {
    let request = moepie_protocol::request::parse(
        Protocol::Messages,
        br#"{"model":"claude-test","messages":[{"role":"user","content":"test"}]}"#,
    )
    .unwrap();
    Invocation {
        mode: Mode::Print,
        account: AccountKey {
            provider: "claude".into(),
            id: "synthetic".into(),
        },
        user: "synthetic@example.invalid".into(),
        model: "claude-test".into(),
        session: SessionKey {
            scope: [0; 32],
            conversation: [0; 32],
            lead: None,
            lead_scope: None,
        },
        generation: 0,
        runs_most: 1,
        proxy: Arc::new(UnusedProxy),
        request,
        tool_result_ids: Vec::new(),
        stream: true,
        deadline: Instant::now() + KEEP,
    }
}

fn completed(root: &Path, call: &Invocation) -> (Saved, PathBuf, PathBuf, Weak<fs::File>) {
    let launcher = launch::Launcher::new(Cli {
        root: root.to_owned(),
        executable: PathBuf::new(),
        opener: PathBuf::new(),
        security: None,
        loopback: false,
    });
    let work = Arc::new(launcher.workspace().unwrap());
    let config = work.path().with_extension("account");
    fs::create_dir(&config).unwrap();
    #[cfg(windows)]
    let pin = moepie_core::fs_store::pin_directory_for_read(&config).unwrap();
    #[cfg(unix)]
    let pin = fs::File::open(&config).unwrap();
    let pin = Arc::new(pin);
    let witness = Arc::downgrade(&pin);
    let mut transcript = transcript::Transcript::new(&config, work.path()).unwrap();
    let project = work
        .path()
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>();
    let project = config.join("projects").join(project);
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user", "sessionId":transcript.id(), "cwd":work.path(), "message":{"content":"test"}});
    let assistant = json!({"type":"assistant", "sessionId":transcript.id(), "uuid":"00000000-0000-4000-8000-000000000001",
        "message":{"type":"message", "role":"assistant", "model":"claude-test", "id":"msg_synthetic",
        "content":[{"type":"text", "text":"hello"}], "stop_reason":"end_turn", "usage":{"input_tokens":1,"output_tokens":1}}});
    fs::write(
        project.join(format!("{}.jsonl", transcript.id())),
        format!("{user}\n{assistant}\n"),
    )
    .unwrap();
    let file = transcript
        .save(&json!("test"), &call.model, |_| true)
        .unwrap()
        .unwrap();
    let path = work.path().to_owned();
    (
        Saved::new(work, file, move |_| pin.metadata().is_ok(), call),
        path,
        config,
        witness,
    )
}

fn released(work: &Path, config: &Path, pin: &Weak<fs::File>) {
    assert!(
        pin.upgrade().is_none(),
        "the account directory is still pinned"
    );
    assert!(!work.exists(), "the Claude workspace was retained");
    fs::remove_dir_all(config).unwrap();
}

#[tokio::test(start_paused = true)]
async fn shelf_releases_directory_pins_on_replacement_expiry_and_shutdown() {
    let root = std::env::temp_dir().join(format!("claude-shelf-test-{}", logins::nonce().unwrap()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("v2")).unwrap();
    let shelf: Arc<Shelf> = Arc::default();
    let call = invocation();
    let key = Key::at(&call, History::of(&call.request.turns));
    let (first, first_work, first_config, first_pin) = completed(&root, &call);
    shelf.put(key.clone(), first, &shelf.epoch());
    assert!(first_pin.upgrade().is_some());
    #[cfg(windows)]
    assert!(fs::rename(&first_config, first_config.with_extension("renamed")).is_err());
    let (second, second_work, second_config, second_pin) = completed(&root, &call);
    shelf.put(key.clone(), second, &shelf.epoch());
    released(&first_work, &first_config, &first_pin);
    assert!(second_pin.upgrade().is_some());
    tokio::time::advance(KEEP).await;
    tokio::task::yield_now().await;
    released(&second_work, &second_config, &second_pin);
    let (last, last_work, last_config, last_pin) = completed(&root, &call);
    shelf.put(key, last, &shelf.epoch());
    shelf.close();
    released(&last_work, &last_config, &last_pin);
    fs::remove_dir_all(root).unwrap();
}
