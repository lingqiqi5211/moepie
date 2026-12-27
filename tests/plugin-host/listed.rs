use super::*;
use listed::{Listed, Published};
use serde_json::{Value, json};
use std::time::SystemTime;

fn config(s: &TestSandbox, mode: &str) -> Init {
    let mut config = init(s);
    let path = s.path("listed.ts");
    fs::write(&path, r#"export default ({magpie}, {mode}) => {
        if (mode === 'broken') throw new Error('missing plugin');
        let release;
        return { auth:{provider:'local',loader:async()=>({baseURL:'https://local.invalid',
            fetch:async()=>new Response(new ReadableStream({start(c){c.enqueue(new Uint8Array([4]))},
                cancel(){release?.()}}))})},
            config(c){ c.provider.local = {models: {fallback:{}}} },
            provider: {id:'local', async models(_, {auth}) {
                if (mode === 'stuck') {
                    magpie.load('local', {listing:1});
                    await new Promise(resolve=>release=resolve);
                }
                if (mode === 'failed') throw new Error('fixture-private');
                if (mode === 'empty') return {};
                return {[auth?.accountId ?? mode]:{capabilities:{input:{image:false},output:{text:false}}}};
            }},
        };
    }"#).unwrap();
    config.plugins[0].target = path.to_string_lossy().into_owned();
    config.plugins[0].options = Some(serde_json::from_value(json!({"mode":mode})).unwrap());
    config
}
async fn ask(book: &mut Listed, host: &Host) -> Arc<Published> {
    assert!(book.start(host, Default::default(), Some(deadline())));
    assert!(!book.start(host, Default::default(), None));
    book.finish().await.unwrap()
}

#[test]
fn old_lists_are_display_only_and_newer_partial_files_merge_by_owner() {
    let s = TestSandbox::new();
    let mut config = init(&s);
    config.plugins.push(Plugin {
        spec: "extra".into(),
        ..config.plugins[0].clone()
    });
    let file = s.path("plugin-providers.json");
    let write = |at: u64, data: &str| {
        fs::write(&file, data).unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + at))
            .unwrap();
    };
    let start = json!([{"spec":"fixture", "id":"local", "methods":null,
        "accounts":[{"key":"local", "binding":"foreign", "models":["good"]}],
        "models":[{"id":"good","variants":null,"image":false,"outputsSaid":true,
          "url":"https://fixture-private@local.invalid"}]},
        {"spec":"extra", "id":"other", "models":null, "options":null}]);
    write(2, &start.to_string());
    let mut book = Listed::new(s.home(), &config);
    let initial = book.current();
    assert!(!initial.answered() && initial.serving("local").is_none());
    let row = &initial.providers[0];
    assert_eq!(row.accounts[0].models, Some(vec!["good".into()]));
    assert!(row.accounts[0].binding.is_empty() && row.models[0].url.is_empty());
    assert_eq!(row.models[0].image, None);
    assert_eq!(row.models[0].outputs, Some(vec![]));
    let changed = r#"[{"spec":"fixture","id":"local","models":[{"id":"new"}]}]"#;
    for (time, bytes) in [
        (1, changed),
        (3, "["),
        (4, "null"),
        (
            5,
            r#"[{"id":"local","spec":"fixture","fellBack":true,"accounts":[{"key":"local"}]}]"#,
        ),
    ] {
        write(time, bytes);
        book.invalidate(&config);
        assert_eq!(book.current().providers[0].models[0].id, "good");
        assert_eq!(book.current().providers.len(), 2);
    }
    write(6, changed);
    book.invalidate(&config);
    assert_eq!(book.current().providers[0].models[0].id, "new");
    fs::remove_file(&file).unwrap();
    config.prefer.insert("local".into(), "extra".into());
    book.invalidate(&config);
    assert_eq!(book.current().providers.len(), 1);
    assert_eq!(book.current().providers[0].id, "other");
    config.plugins.clear();
    book.invalidate(&config);
    assert!(book.current().providers.is_empty());
}

#[tokio::test]
async fn real_bindings_do_not_survive_restart_and_successful_empty_replaces_last_good() {
    let s = TestSandbox::new();
    let host = host(&s);
    let config = |mode| config(&s, mode);
    let file = s.path("data/plugin-providers.json");
    fs::write(
        s.path("data/plugin-auth.json"),
        json!({
            "local":{"type":"api","accountId":"one","key":"fixture-private"},
            "local#b":{"type":"api","accountId":"two","key":"fixture-private"}
        })
        .to_string(),
    )
    .unwrap();
    let mut book = Listed::new(&s.path("data"), &config("ok"));
    assert!(!book.current().answered());
    host.reload(config("ok")).await.unwrap();
    let saved = ask(&mut book, &host).await;
    assert!(saved.answered());
    let (_, live) = saved.serving("local").unwrap();
    let binding = &live.accounts[0].binding;
    assert!(!binding.is_empty());
    let raw = fs::read_to_string(&file).unwrap();
    assert!(!raw.contains(binding) && !raw.contains("binding") && !raw.contains("fixture-private"));
    let legacy: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(legacy[0]["accountId"], "one");
    assert_eq!(legacy[0]["signedIn"], true);
    assert_eq!(legacy[0]["models"][0]["imageSaid"], true);
    assert_eq!(legacy[0]["models"][0]["outputsSaid"], true);
    let mut book = Listed::new(&s.path("data"), &config("failed"));
    assert!(book.current().serving("local").is_none());
    host.reload(config("failed")).await.unwrap();
    assert!(saved.serving("local").is_none());
    let kept = ask(&mut book, &host).await;
    assert_eq!(kept.kept.len(), 3);
    let (_, current) = kept.serving("local").unwrap();
    assert_ne!(&current.accounts[0].binding, binding);
    assert_eq!(current.accounts[1].models, Some(vec!["two".into()]));
    assert_eq!(current.models[0].image, Some(false));
    assert_eq!(current.models[0].outputs, Some(vec![]));
    assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    host.reload(config("broken")).await.unwrap();
    let unavailable = ask(&mut book, &host).await;
    assert!(unavailable.unloaded.contains("local") && unavailable.serving("local").is_none());
    assert_eq!(unavailable.providers[0].models.len(), 2);
    host.reload(config("empty")).await.unwrap();
    let empty = ask(&mut book, &host).await;
    assert!(empty.answered() && empty.kept.is_empty());
    assert!(empty.providers[0].models.is_empty());
    assert_eq!(empty.providers[0].accounts[0].models, Some(vec![]));
    let mut off = config("empty");
    off.plugins.clear();
    book.invalidate(&off);
    assert!(!book.current().answered() && book.current().providers.is_empty());
    host.reload(off).await.unwrap();
    assert!(ask(&mut book, &host).await.answered());
    assert_eq!(fs::read_to_string(file).unwrap(), "[]");
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn stale_and_cancelled_asks_cannot_publish_or_take_the_replacement_binding() {
    let s = TestSandbox::new();
    let host = host(&s);
    let mut book = Listed::new(s.home(), &config(&s, "stuck"));
    let stale = Arc::new(host.reload(config(&s, "stuck")).await.unwrap());
    let room = Room::for_memory(0);
    let blocker = stale
        .fetch(request("/stall"), &[], charge(&room), deadline())
        .await
        .unwrap();
    assert!(book.start(&host, Default::default(), Some(deadline())));
    tokio::select! {
        _ = book.finish() => panic!("fixture did not block"),
        _ = wait_for(&stale, "listing") => (),
    }
    assert!(!book.start(&host, Default::default(), None));
    let next = config(&s, "new");
    host.reload(next.clone()).await.unwrap();
    // A real in-flight RPC can finish after retirement. Its answer can no
    // longer publish, even before the server processes the change event.
    drop(blocker);
    assert!(matches!(
        book.finish().await,
        Err(listed::Error::Publish(_))
    ));
    assert!(!s.path("plugin-providers.json").exists());
    book.invalidate(&next);
    let answer = ask(&mut book, &host).await;
    assert_eq!(answer.providers[0].models[0].id, "new");
    assert!(book.start(&host, Default::default(), Some(Instant::now())));
    assert!(matches!(
        book.finish().await,
        Err(listed::Error::Ask(rpc::Error::Host(Failure::Timeout)))
    ));
    assert!(Arc::ptr_eq(&answer, &book.current()));
    assert!(book.start(&host, Default::default(), None));
    book.settle();
    assert!(!book.start(&host, Default::default(), None));
    assert!(book.finish().await.is_err());
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
}
