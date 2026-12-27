use super::{flows::Vendor, *};
use moepie_cli::{
    Command,
    management::{Commands, accounts::add},
    parse::parse,
};
use moepie_server::signin::{Method, SignIns};
use std::{
    io::{self, Write},
    sync::Mutex,
};
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<u8>>>);
impl Write for Screen {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Screen {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}
#[test]
fn quota_aliases_never_start_an_account_login() {
    let (h, _) = setup(TWO, |_| {});
    let mut unavailable = Vec::new();
    for name in ["quota", "quotas", "account", "accounts"] {
        let cli = parse([name, "add", "pool"].into_iter().map(Into::into).collect()).unwrap();
        let Command::Management(command) = cli.command else {
            panic!()
        };
        if matches!(name, "account" | "accounts") {
            assert!(matches!(command, Commands::Account { .. }));
        } else if command
            .execute(h.home(), NOW)
            .unwrap_err()
            .to_string()
            .contains("not available in this release")
        {
            unavailable.push(name);
        }
    }
    assert_eq!(unavailable, ["quota", "quotas"]);
    for name in ["quota", "quotas", "account", "accounts"] {
        for flag in ["help", "--help", "-h"] {
            let help = parse(vec![name.into(), flag.into()]).unwrap_err();
            assert_eq!(help.code, 0);
            assert!(help.text.contains("Usage:"));
            assert_eq!(
                help.text.contains("accounts add"),
                matches!(name, "account" | "accounts")
            );
        }
    }
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
}
#[tokio::test]
async fn interrupt_during_paste_cancels_without_saving() {
    let (h, rt) = setup("[]", |_| {});
    let mut fake = Vendor::fake().await;
    fake.preferred = Method::Browser;
    let host = SignIns::new(rt, Arc::new(fake).registry());
    let stop = tokio::sync::Notify::new();
    let error = add(
        &host,
        &["add".into(), "pool".into()],
        &mut Vec::new(),
        || {
            stop.notify_one();
            std::future::pending()
        },
        async {
            stop.notified().await;
            Ok(())
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), Error::Canceled.to_string());
    assert_eq!(rows(&h), json!([]));
}
#[tokio::test]
async fn headless_add_uses_device_or_stdin_and_redacts_bad_input() {
    for method in [Method::Device, Method::Browser] {
        let (h, rt) = setup("[]", |_| {});
        let mut fake = Vendor::fake().await;
        fake.preferred = method;
        let v = Arc::new(fake);
        let host = SignIns::new(rt, v.registry())
            .with_listener(|_| Err(io::ErrorKind::PermissionDenied.into()));
        let cli = parse(
            ["accounts", "add", "pool"]
                .into_iter()
                .map(Into::into)
                .collect(),
        )
        .unwrap();
        let Command::Management(Commands::Account { args }) = cli.command else {
            panic!()
        };
        let screen = Screen::default();
        let mut reads = 0;
        let result = add(
            &host,
            &args,
            &mut screen.clone(),
            || {
                reads += 1;
                let text = screen.text();
                let state = text.lines().next().unwrap().split_once('?').unwrap().1;
                let line = if reads == 1 {
                    "https://private.invalid/?code=secret".into()
                } else {
                    format!("{}?code=code-private&{state}\n", v.redirect)
                };
                std::future::ready(Some(line))
            },
            std::future::pending(),
        )
        .await
        .unwrap();
        assert_eq!(result, "Signed in.\n");
        let shown = screen.text();
        assert!(!shown.contains("private") && !shown.contains("secret"));
        if method == Method::Device {
            assert_eq!(reads, 0);
            assert!(shown.contains("VISIBLE"));
        } else {
            assert_eq!(reads, 2);
            assert!(shown.contains("Invalid callback"));
        }
        assert_eq!(rows(&h)[0]["user"], "Test");
        host.shutdown().await;
        let bad = parse(
            ["accounts", "add", "pool", "secret"]
                .into_iter()
                .map(Into::into)
                .collect(),
        )
        .unwrap();
        assert!(!format!("{bad:?}").contains("secret"));
        let Command::Management(command) = bad.command else {
            panic!()
        };
        let e = command.execute(h.home(), NOW).unwrap_err();
        assert!(!format!("{e:?}{e}").contains("secret"));
    }
}
