//! 我们自己在听的 TCP 端口：网页界面、打开别的设备时的门、转发到别的设备的、中转（在另一个进程里听）。
//! 新加一种会听端口的，用 [`listen`]；在别处听的先拿一个 [`Mark`]。不然别的设备经端口转发连得进来。

use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream},
    ops::Deref,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// 记了几次：旧的还没有停完，新的又开了同一个时，要两个都停了才算没有。端口归整个进程，所以不放在 `Core` 里。
static OWN: Mutex<BTreeMap<u16, usize>> = Mutex::new(BTreeMap::new());

fn own() -> MutexGuard<'static, BTreeMap<u16, usize>> {
    OWN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn is(port: u16) -> bool {
    own().contains_key(&port)
}

/// 这台设备上有没有程序在这个端口听。标准库听的时候允许重用地址（不然刚关掉的端口要等一阵才能再听），
/// 所以 Mac 上别的程序在全部地址上听着，仍然听得了 127.0.0.1 的同一个；只有 IPv6 在听的，各个系统上都是这样。
/// 那时本来连那个程序的，会悄悄连到我们这里。
pub(super) fn is_taken(port: u16) -> bool {
    let all: [IpAddr; 2] = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
    all.into_iter().any(|ip| {
        match TcpStream::connect_timeout(&(ip, port).into(), Duration::from_millis(200)) {
            // 没有人听时，系统可能正好拿这个端口去连，连到的是自己
            Ok(s) => s.local_addr().ok() != s.peer_addr().ok(),
            // 在听，但排着队的太多
            Err(e) => e.kind() == io::ErrorKind::TimedOut,
        }
    })
}

/// 拿着它，这个端口就算自己的；端口放开以后才丢掉。
pub(crate) struct Mark(u16);

impl Mark {
    fn add(own: &mut BTreeMap<u16, usize>, port: u16) -> Self {
        *own.entry(port).or_default() += 1;
        Self(port)
    }

    /// 开始听之前就要拿。
    pub fn new(port: u16) -> Self {
        Self::add(&mut own(), port)
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        let mut own = own();
        if let Some(n) = own.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                own.remove(&self.0);
            }
        }
    }
}

/// 自己在听的，从开始听到放开都算自己的。
pub(crate) struct Listening {
    /// 排在前面：先放开端口，再丢掉 `_own`
    socket: TcpListener,
    _own: Mark,
}

impl Deref for Listening {
    type Target = TcpListener;
    fn deref(&self) -> &TcpListener {
        &self.socket
    }
}

/// 听一个端口。`port` 是 0 就由系统分配，这时先听了才知道是几，所以听和记下之间不让别处来查。
pub(crate) fn listen(ip: impl Into<IpAddr>, port: u16) -> io::Result<Listening> {
    let mut own = own();
    let socket = TcpListener::bind((ip.into(), port))?;
    let port = socket.local_addr()?.port();
    let _own = Mark::add(&mut own, port);
    Ok(Listening { socket, _own })
}
