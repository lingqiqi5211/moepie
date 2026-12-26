use super::{WAITING, Waiting};
use tokio::sync::oneshot::error::TryRecvError;

#[test]
fn ipv6_hosts_share_a_slot_count_only_within_the_same_64() {
    let queue = Waiting::default();
    let mut other = queue.enter("2001:db8:0:1::1".parse().unwrap());
    let mut crowd: Vec<_> = (1..WAITING)
        .map(|i| queue.enter(format!("2001:db8:0:2::{i:x}").parse().unwrap()))
        .collect();
    let _new = queue.enter("192.0.2.1".parse().unwrap());
    assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(crowd[0].try_recv(), Err(TryRecvError::Closed));
    assert_eq!(crowd[1].try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn a_mapped_peer_counts_toward_its_ipv4_address() {
    let queue = Waiting::default();
    let mut other = queue.enter("192.0.2.1".parse().unwrap());
    let mut oldest = queue.enter("::ffff:192.0.2.2".parse().unwrap());
    let _rest: Vec<_> = (0..WAITING - 2)
        .map(|_| queue.enter("192.0.2.2".parse().unwrap()))
        .collect();
    let _new = queue.enter("192.0.2.3".parse().unwrap());
    assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(oldest.try_recv(), Err(TryRecvError::Closed));
}
