use moepie_gateway::body::{Error, room::Room};

#[test]
fn uploads_share_the_hard_body_limit_without_waiting() {
    let room = Room::new(4, 12);
    let original = room.reserve_upload(8).unwrap();
    let copy = room.reserve_upload(4).unwrap();
    assert!(matches!(room.reserve_upload(1), Err(Error::Full)));
    assert_eq!(Error::Full.detail().0, 503);
    assert_eq!(room.usage(), (0, 12, 0));
    drop(copy);
    assert_eq!(room.usage(), (0, 8, 0));
    assert!(room.reserve_upload(4).is_ok());
    drop(original);
    assert_eq!(room.usage(), (0, 0, 0));
}
