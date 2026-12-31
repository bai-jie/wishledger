//! 一条线断了、重新连时，别处看到什么。

use std::time::Duration;

use super::{Room, until};
use crate::link::{
    ask::{CONNECT, Unanswered},
    links::Links,
    network::Network,
};

/// 对方退出以后，留着的流都断了，重新连可能要等很久：这期间不能还写着连着，也只由一处去连。
#[test]
fn a_lost_line_is_seen_at_once_and_reconnected_by_one() {
    let r = Room::new();
    let links = Links::new(r.phone.clone(), r.me.clone(), r.mine.clone());
    links.at(r.far_key, r.far.address().unwrap());
    let line = links.to(&r.far_key).unwrap();
    line.reach("/echo", b"").unwrap().unwrap();
    assert!(line.now().up);

    r.wires.cut();
    r.wires.slow(Duration::from_millis(300));
    std::thread::scope(|s| {
        let first = s.spawn(|| line.ask("/echo", b"1"));
        until("看到断了", || !line.now().up);
        assert_eq!(line.now().trouble.as_deref(), Some("连接断了"));
        // 正在连：别处不另外去连，来问的马上说没有做
        assert!(line.reach("/echo", b"").is_none());
        let e = line.ask("/echo", b"2").unwrap_err();
        assert!(matches!(e, Unanswered::NotDone(_)), "{e:?}");
        assert!(!first.is_finished());
        assert_eq!(first.join().unwrap().unwrap().body, b"1");
    });
    assert!(line.now().up && line.now().trouble.is_none());

    // 真的不在了：这一问没有做，以后别处还能去试
    r.wires.slow(Duration::ZERO);
    r.wires.leave(&r.far);
    r.wires.cut();
    until("断了", || line.ask("/echo", b"").is_err());
    assert!(!line.now().up);
    assert!(line.reach("/echo", b"").unwrap().is_err());
}

/// 那台关掉了，这边还以为连着：下一问很快就知道断了，不等满连一次的时限。
#[test]
fn a_line_thought_to_be_up_does_not_wait_long_to_connect_again() {
    let r = Room::new();
    let links = Links::new(r.phone.clone(), r.me.clone(), r.mine.clone());
    links.at(r.far_key, r.far.address().unwrap());
    let line = links.to(&r.far_key).unwrap();
    line.reach("/echo", b"").unwrap().unwrap();
    assert_eq!(*r.phone.waits.lock().unwrap(), Some(CONNECT));
    r.wires.leave(&r.far);
    r.wires.cut();
    until("流断了", || {
        !line.now().up || line.ask("/echo", b"").is_err()
    });
    let e = line.ask("/echo", b"").unwrap_err();
    assert!(matches!(e, Unanswered::NotDone(_)), "{e:?}");
    assert!(!line.now().up);
    let waited = r.phone.waits.lock().unwrap().unwrap();
    assert!(waited <= Duration::from_secs(10), "{waited:?}");
}
