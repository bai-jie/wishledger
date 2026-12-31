//! 接进来的流：核对是谁、用来做什么，再交给上层。还没核对的都是陌生人，时间和个数都给得少。

use std::{
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use super::{
    ask::{Answers, HANDSHAKE, answer_all},
    network::Network,
    purpose::{Opening, Purpose, Refusal, Reply, read_head, write_head},
    secure::{self, Identity, Secure},
};

/// 同时在核对的。
const UNPROVEN: usize = 16;
/// 核对过的设备同时开着的。
const PROVEN: usize = 64;

/// 占一个位子，丢掉就让出来。
pub(crate) struct Seat(Arc<AtomicUsize>);

impl Seat {
    pub(crate) fn take(all: &Arc<AtomicUsize>, most: usize) -> Option<Self> {
        let one_more = |n| (n < most).then_some(n + 1);
        all.try_update(Ordering::SeqCst, Ordering::SeqCst, one_more)
            .ok()
            .map(|_| Self(all.clone()))
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 一直接，直到网络停了。
pub fn listen(network: &dyn Network, me: &Arc<Identity>, answers: &Arc<dyn Answers>) {
    let (unproven, proven) = <(Arc<AtomicUsize>, Arc<AtomicUsize>)>::default();
    while let Ok(incoming) = network.accept() {
        // 满了就断开，对方看到的是没有连上
        let Some(seat) = Seat::take(&unproven, UNPROVEN) else {
            continue;
        };
        let (me, answers, proven) = (me.clone(), answers.clone(), proven.clone());
        std::thread::spawn(move || {
            let Some((s, purpose, _seat)) = meet(incoming.stream, &me, &*answers, &proven) else {
                return;
            };
            drop(seat);
            // 断了、说的看不懂，都是不再答；对方自己会发现
            let _ = match purpose {
                Purpose::Ask => answer_all(s, &*answers),
            };
        });
    }
}

/// 核对是谁、用来做什么。不行的说一声原因，就断开。
fn meet(
    stream: UnixStream,
    me: &Identity,
    answers: &dyn Answers,
    proven: &Arc<AtomicUsize>,
) -> Option<(Secure, Purpose, Seat)> {
    let mut s = secure::accept(stream, me, HANDSHAKE).ok()?;
    s.until(Some(Instant::now() + HANDSHAKE));
    let mut refuse = |why| {
        let _ = write_head(&mut s.writing, &Reply::Refused(why));
        None
    };
    if !answers.knows(&s.peer) {
        return refuse(Refusal::Stranger);
    }
    let Some(seat) = Seat::take(proven, PROVEN) else {
        return refuse(Refusal::Busy);
    };
    let purpose = match read_head(&mut s.reading) {
        Ok(Opening { purpose }) => purpose,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return refuse(Refusal::Purpose),
        Err(_) => return None,
    };
    write_head(&mut s.writing, &Reply::Go).ok()?;
    Some((s, purpose, seat))
}
