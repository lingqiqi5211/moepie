use super::*;

#[test]
fn preview_reads_openings_without_reserving_them() {
    let f = Fixture::sample(json!([
        {"id":"both","members":["a/x","b/x"],"affinity":"session"},
        {"id":"outer","members":["group/both"],"affinity":"session"}
    ]));
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let mut pick = |model, id: &str, mode| {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("session_id", id.parse().unwrap());
        let session = Session::identify(&headers, b"{}", &Request::default());
        let mut v = f.view();
        v.session = Some((&session, &table));
        v.planning.mode = mode;
        plan(&f.generation, &mut scheduler, &v, &query(model))
            .unwrap()
            .order[0]
            .provider
            .id
            .clone()
    };
    for id in ["one", "two", "three"] {
        assert_eq!(pick("both", id, Mode::Peek), "a");
    }
    assert_eq!(pick("both", "one", Mode::Advance), "a");
    assert_eq!(pick("both", "two", Mode::Peek), "b");
    assert_eq!(pick("both", "three", Mode::Peek), "b");
    assert_eq!(pick("both", "two", Mode::Advance), "b");
    assert_eq!(pick("both", "three", Mode::Peek), "a");
    assert_eq!(pick("outer", "one", Mode::Advance), "a");
    assert_eq!(pick("outer", "two", Mode::Advance), "a");
}

#[test]
fn rejected_pin_releases_a_real_opening_and_leaves_previews_alone() {
    let f = Fixture::sample(json!([{"id":"both","members":["a/x","b/x"],"affinity":"session"}]));
    let table = Affinity::default();
    let mut scheduler = Scheduler::default();
    let mut run = |id: &str, mode, pin: &str| {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("session_id", id.parse().unwrap());
        let session = Session::identify(&headers, b"{}", &Request::default());
        let mut v = f.view();
        v.session = Some((&session, &table));
        v.planning.mode = mode;
        let mut q = query("both");
        q.pin = pin;
        plan(&f.generation, &mut scheduler, &v, &q)
    };
    assert_eq!(
        run("one", Mode::Advance, "missing").err().unwrap().status,
        404
    );
    assert_eq!(ids(&run("two", Mode::Advance, "").unwrap()), ["a", "b"]);
    assert_eq!(run("two", Mode::Peek, "missing").err().unwrap().status, 404);
    assert_eq!(ids(&run("three", Mode::Peek, "").unwrap()), ["b", "a"]);
}

#[test]
fn rotating_preview_does_not_advance() {
    let f = Fixture::sample(json!([{"id":"both","members":["a/x","b/x"],"routing":"rotate"}]));
    let mut scheduler = Scheduler::default();
    let mut pick = |mode| {
        let mut v = f.view();
        v.planning.mode = mode;
        plan(&f.generation, &mut scheduler, &v, &query("both"))
            .unwrap()
            .order[0]
            .provider
            .id
            .clone()
    };
    let first = pick(Mode::Peek);
    assert_eq!(pick(Mode::Peek), first);
    assert_eq!(pick(Mode::Advance), first);
    assert_ne!(pick(Mode::Advance), first);
}
