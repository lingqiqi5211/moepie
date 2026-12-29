use super::*;
use crate::serving::address::{change, port, socket};
use std::time::Instant;

#[derive(Clone, Copy)]
enum AfterMove {
    Retry,
    Expire,
    RequestExpiry,
    ReplacementCrash,
    SameBytes,
    NewCredential,
    NewNotice,
    DiscoveryOff,
    Close,
}

async fn busy_notice_during_move(action: AfterMove) {
    let s = TestSandbox::new();
    start_fixture(&s, true);
    let service = Service::start(&s).await;
    assert_availability(&service, true).await;
    let left = seat(&service, SEAT, "person").await;
    let token = service.token.clone();
    service.close().await;

    let logins = s.path("logins.json");
    let mut original = json!([{"id":left.id,"agent":"plugin:example-local","home":SEAT,
        "user":"person","on":true,"future":[1,2]}]);
    let initial_notice = match action {
        AfterMove::Expire => Some("list-expired"),
        AfterMove::RequestExpiry => None,
        _ => {
            original[0]["lapsed"] = json!("Sign in again");
            Some("list-renewed")
        }
    };
    fs::write(&logins, original.to_string()).unwrap();
    let marker_path = s.path("plugin-auth.json.lock");
    fs::write(&marker_path, b"synthetic active writer").unwrap();
    if let Some(notice) = initial_notice {
        marker(&s, notice, true);
    }
    let before = socket().local_addr().unwrap();
    port(&s, before.port());
    let runtime = Runtime::open(s.home(), Arc::new(SystemClock)).unwrap();
    let (mut service, control) = Service::serve_at(&s, token, runtime, "").await;
    assert_eq!(control.address(), Some(before));
    // The listing applies its sign-in observations before exposing the other seat.
    timeout(Duration::from_secs(10), async {
        while !service.ask("other-1").await.status().is_success() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the old listing never became ready");
    if let Some(notice) = initial_notice {
        assert!(s.path("list-said-reached").is_file());
        marker(&s, notice, false);
    } else {
        marker(&s, "http-expired", true);
        assert_eq!(refused(&service).await, 401);
        marker(&s, "http-expired", false);
    }
    // Only pick the destination once the old listener is live. No child
    // started for the first listing should inherit the reservation.
    let after = socket().local_addr().unwrap();
    assert_ne!(before, after);
    let new_notice = format!("list-expired-{}", after.port());
    if matches!(action, AfterMove::NewNotice) {
        marker(&s, &new_notice, true);
    }
    let move_started = Instant::now();
    assert_eq!(
        change(&s, &service, &control, after.port()).await,
        Ok(after)
    );
    let listener_moved = move_started.elapsed();
    assert_eq!(control.address(), Some(after));
    service.base = format!("http://{after}/v1");
    wait_for_marker(&s, &format!("lapse-host-{}", after.port())).await;
    assert_eq!(fs::read(&marker_path).unwrap(), b"synthetic active writer");
    assert_eq!(fs::read_to_string(&logins).unwrap(), original.to_string());

    let auth = s.path("plugin-auth.json");
    match action {
        AfterMove::Retry | AfterMove::Expire | AfterMove::RequestExpiry => {}
        AfterMove::ReplacementCrash => {
            assert_availability(&service, false).await;
            let host_marker = s.path(&format!("lapse-host-{}", after.port()));
            let pid = fs::read_to_string(&host_marker).unwrap();
            assert!(pid.parse::<u32>().is_ok());
            marker(&s, "http-crash-once", true);
            assert!(!service.ask("other-1").await.status().is_success());
            timeout(Duration::from_secs(10), async {
                while !fs::read_to_string(&host_marker)
                    .is_ok_and(|next| next != pid && next.parse::<u32>().is_ok())
                {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the crashed Bun host was not replaced on the same listener");
            assert!(!s.path("http-crash-once").exists());
            assert_availability(&service, false).await;
        }
        AfterMove::NewNotice => {
            wait_for_marker(&s, &format!("list-expired-reached-{}", after.port())).await;
            marker(&s, &new_notice, false);
        }
        AfterMove::DiscoveryOff => {
            policy(&s, json!(true));
            service
                .wait_for("discovery after listener move", Some("free-2"))
                .await;
            policy(&s, json!(false));
            assert_availability(&service, false).await;
        }
        AfterMove::Close => {
            let token = service.token.clone();
            service.close().await;
            fs::remove_file(marker_path).unwrap();
            service = Service::open(&s, token).await;
            assert_availability(&service, false).await;
            assert_eq!(fs::read_to_string(logins).unwrap(), original.to_string());
            service.close().await;
            return;
        }
        AfterMove::SameBytes => {
            // write_atomic skips identical bytes on an already private file.
            // Replace it as a peer would, even on coarse timestamp filesystems.
            let bytes = fs::read(&auth).unwrap();
            let before = fs::metadata(&auth).unwrap().modified().unwrap();
            let replacement = s.path("peer-auth.json");
            write_atomic(&replacement, &bytes, Access::Private).unwrap();
            fs::File::options()
                .write(true)
                .open(&replacement)
                .unwrap()
                .set_modified(before + Duration::from_secs(2))
                .unwrap();
            fs::rename(replacement, &auth).unwrap();
            assert_ne!(fs::metadata(&auth).unwrap().modified().unwrap(), before);
            assert_eq!(fs::read(&auth).unwrap(), bytes);
        }
        AfterMove::NewCredential => {
            let mut next: Value = serde_json::from_slice(&fs::read(&auth).unwrap()).unwrap();
            next[SEAT]["key"] = json!("synthetic-replaced");
            write_atomic(&auth, next.to_string().as_bytes(), Access::Private).unwrap();
        }
    }
    fs::remove_file(marker_path).unwrap();
    let released = move_started.elapsed();
    if matches!(action, AfterMove::Retry) {
        let mut expected = original;
        expected[0].as_object_mut().unwrap().remove("lapsed");
        timeout(Duration::from_secs(4), async {
            loop {
                let saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
                if saved == expected {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("pending renewal was lost (listener moved after {listener_moved:?}, marker released after {released:?})"));
        assert_availability(&service, true).await;
    } else if matches!(action, AfterMove::Expire | AfterMove::RequestExpiry) {
        let mut saved = timeout(Duration::from_secs(4), async {
            loop {
                let saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
                if saved[0]["lapsed"].as_str().is_some_and(|text| !text.is_empty()) {
                    break saved;
                }
                sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap_or_else(|_| panic!("pending expiry was lost (listener moved after {listener_moved:?}, marker released after {released:?})"));
        saved[0].as_object_mut().unwrap().remove("lapsed");
        assert_eq!(saved, original);
        assert_availability(&service, false).await;
    } else {
        let raw = original.to_string();
        assert!(
            timeout(Duration::from_secs(4), async {
                loop {
                    if fs::read_to_string(&logins).unwrap() != raw {
                        return;
                    }
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .is_err(),
            "a superseded renewal changed preferences after releasing the marker at {released:?}"
        );
        assert!(
            !s.path("logins.json.bak").exists(),
            "a superseded renewal briefly changed preferences"
        );
    }
    service.close().await;
}

#[tokio::test]
async fn busy_renewal_survives_a_listener_move() {
    busy_notice_during_move(AfterMove::Retry).await;
}

#[tokio::test]
async fn busy_expiry_survives_a_listener_move() {
    busy_notice_during_move(AfterMove::Expire).await;
}

#[tokio::test]
async fn a_request_expiry_survives_the_listener_move() {
    busy_notice_during_move(AfterMove::RequestExpiry).await;
}

#[tokio::test]
async fn a_crashed_replacement_does_not_replay_the_old_renewal() {
    busy_notice_during_move(AfterMove::ReplacementCrash).await;
}

#[tokio::test]
async fn a_listener_move_drops_a_busy_renewal_after_an_auth_file_change() {
    busy_notice_during_move(AfterMove::SameBytes).await;
    busy_notice_during_move(AfterMove::NewCredential).await;
}

#[tokio::test]
async fn a_new_listener_notice_supersedes_the_old_renewal() {
    busy_notice_during_move(AfterMove::NewNotice).await;
}

#[tokio::test]
async fn moved_renewals_do_not_survive_discovery_off_or_shutdown() {
    busy_notice_during_move(AfterMove::DiscoveryOff).await;
    busy_notice_during_move(AfterMove::Close).await;
}
