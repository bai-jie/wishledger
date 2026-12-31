//! 测试用的假网络，全在内存里：能断、能慢，记得经过的每个字节。

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use rustix::event::{PollFd, PollFlags, poll};

use super::{
    lock,
    network::{Address, Incoming, Network, NetworkKey, Route},
};

/// 几台设备在同一个网络里。
#[derive(Default)]
pub struct Wires {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    doors: HashMap<NetworkKey, Sender<Incoming>>,
    /// 经过的字节，两个方向、每条流都在一起
    seen: Vec<u8>,
    /// 每一段（最多 16 KB）晚多久
    delay: Duration,
    /// 每条流从连过去的一方发出多少字节以后断开
    cut_after: Option<usize>,
    /// 正开着的，断的时候用；每条两个，前面是哪两台，第一个是交来要送的那一台
    open: Vec<([NetworkKey; 2], UnixStream)>,
    /// 各台交来、读到了还没有送过去的有几段
    moving: HashMap<NetworkKey, usize>,
}

/// 网络上的一台。
pub struct Fake {
    wires: Arc<Wires>,
    key: NetworkKey,
    port: u16,
    door: Mutex<Receiver<Incoming>>,
    /// 上一次连出去最多肯等多久
    pub waits: Mutex<Option<Duration>>,
}

impl Wires {
    pub fn join(self: &Arc<Self>, n: u8) -> Arc<Fake> {
        self.join_as(NetworkKey([n; 32]), 0)
    }
    /// 用这个网络公钥；`port` 只记着。
    pub fn join_as(self: &Arc<Self>, key: NetworkKey, port: u16) -> Arc<Fake> {
        let (tx, rx) = channel();
        lock(&self.state).doors.insert(key, tx);
        Arc::new(Fake {
            wires: self.clone(),
            key,
            port,
            door: Mutex::new(rx),
            waits: Mutex::default(),
        })
    }
    pub fn slow(&self, delay: Duration) {
        lock(&self.state).delay = delay;
    }
    pub fn cut_after(&self, bytes: Option<usize>) {
        lock(&self.state).cut_after = bytes;
    }
    /// 断开现在的全部流。
    pub fn cut(&self) {
        for (_, s) in lock(&self.state).open.drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
    /// 这一台不在了。
    pub fn leave(&self, who: &Fake) {
        lock(&self.state).doors.remove(&who.key);
    }
    pub fn seen(&self) -> Vec<u8> {
        lock(&self.state).seen.clone()
    }

    /// 一个方向，`who` 交来的：读到多少送多少，只关一个方向也照样传过去。
    fn carry(
        self: &Arc<Self>,
        who: NetworkKey,
        from: &UnixStream,
        to: &UnixStream,
        mut most: Option<usize>,
    ) {
        let (wires, mut from, mut to) = (
            self.clone(),
            from.try_clone().unwrap(),
            to.try_clone().unwrap(),
        );
        std::thread::spawn(move || {
            let mut buf = [0; 16 << 10];
            loop {
                let room = most.map_or(buf.len(), |m| m.min(buf.len()));
                if room == 0 {
                    for s in [&from, &to] {
                        let _ = s.shutdown(Shutdown::Both);
                    }
                    return;
                }
                // 先记下再读：`leave` 随时看，都看得到路上的
                let mut fds = [PollFd::new(&from, PollFlags::IN)];
                let _ = poll(&mut fds, None);
                *lock(&wires.state).moving.entry(who).or_default() += 1;
                let n = from.read(&mut buf[..room]).unwrap_or(0);
                let delay = {
                    let mut state = lock(&wires.state);
                    state.seen.extend(&buf[..n]);
                    state.delay
                };
                std::thread::sleep(delay);
                let sent = n > 0 && to.write_all(&buf[..n]).is_ok();
                *lock(&wires.state).moving.entry(who).or_default() -= 1;
                if !sent {
                    let _ = to.shutdown(Shutdown::Write);
                    let _ = from.shutdown(Shutdown::Read);
                    return;
                }
                most = most.map(|m| m - n);
            }
        });
    }
}

impl Fake {
    pub fn key(&self) -> NetworkKey {
        self.key
    }
}

impl Network for Fake {
    fn address(&self) -> Result<Address, String> {
        Ok(Address {
            key: self.key,
            ips: vec![],
            relay: None,
        })
    }
    fn connect(&self, to: &Address, within: Duration) -> Result<UnixStream, String> {
        *lock(&self.waits) = Some(within);
        let (ours, near) = UnixStream::pair().unwrap();
        let (far, theirs) = UnixStream::pair().unwrap();
        // Mac 上一对只存得下 8 KB，在哪里都照那样，写得多的才会真的等
        for s in [&ours, &near, &far, &theirs] {
            rustix::net::sockopt::set_socket_send_buffer_size(s, 8 << 10).unwrap();
        }
        let cut = {
            let mut state = lock(&self.wires.state);
            let door = state.doors.get(&to.key).ok_or("找不到那台设备")?;
            let (from, stream) = (self.key, theirs);
            door.send(Incoming { from, stream })
                .map_err(|_| "那台设备不在")?;
            state
                .open
                .push(([self.key, to.key], near.try_clone().unwrap()));
            state
                .open
                .push(([to.key, self.key], far.try_clone().unwrap()));
            state.cut_after
        };
        self.wires.carry(self.key, &near, &far, cut);
        self.wires.carry(to.key, &far, &near, None);
        Ok(ours)
    }
    fn accept(&self) -> Result<Incoming, String> {
        lock(&self.door).recv().map_err(|_| "网络停了".into())
    }
    fn moved(&self) {}
    fn route(&self, _: &NetworkKey) -> Option<Route> {
        None
    }
    fn leave(&self) {
        // 等这一台交来的都送到（别人发来的不管），不是等一个固定的时间：机器忙的时候，几十毫秒里可能一步也没有走
        let until = Instant::now() + Duration::from_secs(2);
        let on_the_way = || {
            let state = lock(&self.wires.state);
            let unread = |s: &UnixStream| rustix::io::ioctl_fionread(s).is_ok_and(|n| n > 0);
            state.moving.get(&self.key).is_some_and(|n| *n > 0)
                || (state.open.iter()).any(|(ends, s)| ends[0] == self.key && unread(s))
        };
        while on_the_way() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn stop(&self) {
        let mut state = lock(&self.wires.state);
        state.doors.remove(&self.key);
        state.open.retain(|(ends, s)| {
            let ours = ends.contains(&self.key);
            if ours {
                let _ = s.shutdown(Shutdown::Both);
            }
            !ours
        });
    }
    fn port(&self) -> Option<u16> {
        (self.port > 0).then_some(self.port)
    }
    fn trouble(&self) -> Option<String> {
        None
    }
}
