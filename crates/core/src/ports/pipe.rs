//! 把一条 TCP 连接和一条设备之间的流接起来。两个方向各在一个线程里，各自说完：一边说完了，另一边还能接着说。
//! 不限多久没有动静：有的 TCP 连接会停很久。断了由下面的网络、TCP 的 keepalive 发现。

use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use rustix::net::sockopt;

use crate::link::secure::{Cut, Secure};

const CHUNK: usize = 64 << 10;

/// 一条转发着的连接，从别处断得开。先有它，再查许不许；查的时候刚好收回的，要么查出来不许，要么被它断开。
pub(super) struct Live {
    stream: Cut,
    tcp: Mutex<Option<TcpStream>>,
    over: AtomicBool,
}

impl Live {
    pub fn new(s: &Secure) -> Self {
        Self {
            stream: s.cut(),
            tcp: Mutex::default(),
            over: AtomicBool::new(false),
        }
    }

    /// 两头都马上断开。
    pub fn cut(&self) {
        self.over.store(true, Ordering::SeqCst);
        self.stream.cut();
        let tcp = self.tcp.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tcp) = &*tcp {
            let _ = tcp.shutdown(Shutdown::Both);
        }
    }

    /// 没有好好说完就断了。
    pub fn is_cut(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// 连好的那一头也归它断。已经断了的不行。
    pub fn hold(&self, tcp: &TcpStream) -> io::Result<()> {
        let mut held = self.tcp.lock().unwrap_or_else(PoisonError::into_inner);
        *held = Some(tcp.try_clone()?);
        match self.over.load(Ordering::SeqCst) {
            true => Err(io::ErrorKind::ConnectionAborted.into()),
            false => Ok(()),
        }
    }
}

/// 过了多少字节。
#[derive(Default)]
pub(super) struct Traffic {
    /// 从本机的 TCP 读到、交给那台设备的
    pub sent: AtomicU64,
    pub received: AtomicU64,
}

/// 一直到两个方向都说完，或断了。`tcp` 要已经交给 `live`。
pub(super) fn pipe(mut s: Secure, tcp: &TcpStream, live: &Live, traffic: &Traffic) {
    // 小块的不等着凑成大的
    let _ = tcp.set_nodelay(true);
    let _ = sockopt::set_socket_keepalive(tcp, true);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _ = sockopt::set_tcp_keepidle(tcp, std::time::Duration::from_secs(60));
    s.until(None);
    let Secure {
        mut reading,
        mut writing,
        ..
    } = s;
    let ended = |r: io::Result<()>| {
        if r.is_err() {
            live.cut();
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            ended((|| {
                carry(&mut &*tcp, &mut writing, &traffic.sent)?;
                writing.finish()
            })());
        });
        ended(
            carry(&mut reading, &mut &*tcp, &traffic.received).and_then(|()| {
                match tcp.shutdown(Shutdown::Write) {
                    // 那一头已经整个关了
                    Err(e) if e.kind() != io::ErrorKind::NotConnected => Err(e),
                    _ => Ok(()),
                }
            }),
        );
    });
    // 对方收没收，不靠写的时候出不出错来看（各系统不一样）：两头都完了就整个关掉
    let _ = tcp.shutdown(Shutdown::Both);
}

/// 一个方向，到说完为止。
fn carry(from: &mut impl Read, to: &mut impl Write, count: &AtomicU64) -> io::Result<()> {
    let mut buf = vec![0; CHUNK];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
        count.fetch_add(n as u64, Ordering::Relaxed);
    }
}
