use super::*;

#[tokio::test]
async fn retire_sends_retire_logins_when_pending_empty_and_recent_present() {
    let dir = tempfile::tempdir().unwrap();
    let channel = Channel::new(Some(dir.path().to_path_buf()));
    let (tx, _rx) = mpsc::channel(4);
    let call_id = channel.register(tx, true).unwrap();
    let req = ToHost::Fetch {
        v: Version::V1,
        id: call_id,
        window: WINDOW,
        params: Box::new(Fetch {
            provider: "demo".into(),
            account: "demo".into(),
            binding: "seat".into(),
            model: "m".into(),
            path: "/".into(),
            method: "GET".into(),
            proxy: "direct".into(),
            ..Default::default()
        }),
        body: None,
        body_bytes: None,
    };
    let packet = Packet::new(&req).unwrap();
    channel
        .open(
            call_id,
            packet,
            None,
            (&req, Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    let _opening = channel.write().await;
    channel.release(call_id);
    assert!(channel.empty());
    let abort = channel.write().await;
    assert!(
        std::str::from_utf8(&abort.bytes)
            .unwrap()
            .contains(r#""method":"abort""#)
    );
    channel.retire();
    let next = tokio::time::timeout(Duration::from_secs(1), channel.write())
        .await
        .expect("retire() must enqueue RetireLogins when recent is non-empty");
    assert!(
        std::str::from_utf8(&next.bytes)
            .unwrap()
            .contains(r#""method":"retireLogins""#)
    );
}
