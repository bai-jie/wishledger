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
    streams::{Streams, Way},
};

/// 同时在核对的。
const UNPROVEN: usize = 16;
/// 核对过的设备同时开着的。
const PROVEN: usize = 64;
/// 同时来配对的：多半是陌生人，不能占认得的设备的位子。
const PAIRING: usize = 4;
/// 转发着的端口：会开很久，不能占一问一答的位子。每台设备几条在 ports/serve.rs。
const FORWARDING: usize = 128;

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

#[derive(Clone, Default)]
struct Seats {
    unproven: Arc<AtomicUsize>,
    proven: Arc<AtomicUsize>,
    pairing: Arc<AtomicUsize>,
    forwarding: Arc<AtomicUsize>,
}

/// 一直接，直到网络停了。`streams`：移除一台时用它断开。
pub fn listen(
    network: &dyn Network,
    me: &Arc<Identity>,
    answers: &Arc<dyn Answers>,
    streams: &Arc<Streams>,
) {
    let seats = Seats::default();
    while let Ok(incoming) = network.accept() {
        // 满了就断开，对方看到的是没有连上
        let Some(seat) = Seat::take(&seats.unproven, UNPROVEN) else {
            continue;
        };
        let (me, answers) = (me.clone(), answers.clone());
        let (streams, seats) = (streams.clone(), seats.clone());
        // 马上要停的也断开，它会再来
        let Some(guest) = streams.doors.guest() else {
            continue;
        };
        std::thread::spawn(move || {
            let met = meet(incoming.stream, &me, &*answers, &streams, &seats);
            let Some((s, purpose, _seat)) = met else {
                return;
            };
            drop(seat);
            // 断了、说的看不懂，都是不再答；对方自己会发现
            match purpose {
                Purpose::Ask => drop(answer_all(s, &*answers, &guest)),
                Purpose::Pair => {
                    drop(guest);
                    answers.pair(s);
                }
                // 会开很久：要换网络时不等它，直接断
                Purpose::Forward { port } => {
                    drop(guest);
                    answers.forward(s, &port);
                }
            }
        });
    }
}

/// 核对是谁、用来做什么。不行的说一声原因，就断开。
fn meet(
    stream: UnixStream,
    me: &Identity,
    answers: &dyn Answers,
    streams: &Arc<Streams>,
    seats: &Seats,
) -> Option<(Secure, Purpose, Seat)> {
    let mut s = secure::accept(stream, me, HANDSHAKE).ok()?;
    s.until(Some(Instant::now() + HANDSHAKE));
    // 先听它要做什么，再看认不认得：来配对的都还不认得
    let purpose = match read_head(&mut s.reading) {
        Ok(Opening { purpose }) => Some(purpose),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => None,
        Err(_) => return None,
    };
    // 先登记再查，见 streams.rs。来配对的不登记：重新配对时给的权限变少，会把正谈着的这一条也断掉；
    // 它什么也做不了，配对完了、停下时由那边自己断
    if purpose != Some(Purpose::Pair) {
        streams.add(&s, Way::In);
    }
    let seated = |purpose, all, most| match Seat::take(all, most) {
        Some(seat) => Ok((purpose, seat)),
        None => Err(Refusal::Busy),
    };
    let go = match purpose {
        // 认得的也一样：没有在配对，就没有这件事
        Some(Purpose::Pair) if !answers.pairs() => Err(Refusal::Stranger),
        Some(Purpose::Pair) => seated(Purpose::Pair, &seats.pairing, PAIRING),
        // 认不出的用途也只说不认得：陌生人不用知道我们会什么
        _ if !answers.knows(&s.peer) => Err(Refusal::Stranger),
        None => Err(Refusal::Purpose),
        Some(p @ Purpose::Forward { .. }) => seated(p, &seats.forwarding, FORWARDING),
        Some(purpose) => seated(purpose, &seats.proven, PROVEN),
    };
    let reply = go
        .as_ref()
        .map_or_else(|why| Reply::Refused(*why), |_| Reply::Go);
    write_head(&mut s.writing, &reply).ok()?;
    let (purpose, seat) = go.ok()?;
    Some((s, purpose, seat))
}
