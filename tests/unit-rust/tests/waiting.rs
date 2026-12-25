use moepie_gateway::waiting::{Timeout, Wait, Waiting};
use std::time::Duration;
fn s(t: u64) -> Duration {
    Duration::from_secs(t)
}

#[test]
fn show_then_claim_once() {
    let mut w = Waiting::default();
    assert!(!w.check(s(14)).show);
    assert!(w.check(s(15)).show);
    assert_eq!(w.check(s(29)).next, Some(s(1)));
    assert_eq!(w.check(s(30)).timeout, Some(Timeout::Unknown));
    assert_eq!(Timeout::Unknown.status(), 504);
    assert_eq!(w.check(s(31)).timeout, None);
    let mut w = Waiting::default();
    w.stop();
    assert!(!w.check(s(130)).show);
    assert_eq!(w.check(s(130)).next, None);
}
#[test]
fn waits_overlap_without_double_counting() {
    let mut w = Waiting::default();
    w.begin(Wait::Queue, s(10));
    w.begin(Wait::Classifier, s(15));
    w.begin(Wait::Queue, s(20));
    w.end(Wait::Queue, s(25));
    w.end(Wait::Classifier, s(40));
    w.end(Wait::Queue, s(50));
    let c = w.check(s(69));
    assert_eq!((c.queued, c.unknown, c.next), (s(40), s(29), Some(s(1))));
    assert_eq!(w.check(s(70)).timeout, Some(Timeout::Unknown));
}
#[test]
fn masking_pauses_both_clocks() {
    let mut w = Waiting::default();
    w.begin(Wait::Queue, s(0));
    w.begin(Wait::Masking, s(100));
    w.begin(Wait::Masking, s(130));
    w.end(Wait::Masking, s(150));
    let c = w.check(s(200));
    assert!(c.show);
    assert_eq!((c.timeout, c.next), (None, None));
    w.end(Wait::Masking, s(200));
    assert_eq!(w.check(s(219)).next, Some(s(1)));
    assert_eq!(w.check(s(220)).timeout, Some(Timeout::Total));
}
#[test]
fn body_room_is_not_an_upload() {
    let mut w = Waiting::new(Some(20));
    w.begin(Wait::Body, s(0));
    w.received(8);
    w.end(Wait::Body, s(10));
    w.begin(Wait::BodyRoom, s(10));
    assert_eq!(w.check(s(119)).next, Some(s(1)));
    let c = w.check(s(120));
    assert_eq!(
        (c.reading, c.queued, c.timeout),
        (s(10), s(110), Some(Timeout::Total))
    );
    assert_eq!(Timeout::Total.status(), 504);
}
#[test]
fn body_timeout_during_and_between_reads() {
    for (length, bytes, expected) in [
        (Some(10), 9, Timeout::Body),
        (Some(10), 10, Timeout::Unknown),
        (None, 2, Timeout::Unknown),
    ] {
        let mut w = Waiting::new(length);
        w.begin(Wait::Body, s(0));
        assert_eq!(w.check(s(50)).timeout, None);
        w.received(bytes);
        w.end(Wait::Body, s(60));
        assert_eq!(w.check(s(90)).timeout, Some(expected));
    }
    let mut w = Waiting::default();
    w.begin(Wait::Body, s(0));
    assert_eq!(w.check(s(120)).timeout, Some(Timeout::Body));
    assert_eq!(Timeout::Body.status(), 408);
}
