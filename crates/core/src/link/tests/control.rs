//! fd 跟着各自的那一行，次序不乱；少了、太长、说了半句都看得出来。

use std::{
    io::{ErrorKind, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
};

use crate::link::{
    control::{FromNetwork, MAX_LINE, Orders, ToNetwork, hear, say, send},
    network::{Address, NetworkKey},
};

fn connect(id: u64) -> ToNetwork {
    let to = Address {
        key: NetworkKey([1; 32]),
        ips: vec!["[::1]:9".parse().unwrap()],
        relay: None,
    };
    let seconds = 5;
    ToNetwork::Connect { id, to, seconds }
}

#[test]
fn each_socket_follows_its_line() {
    let (core, network) = UnixStream::pair().unwrap();
    // 每行带一条，读到哪一条就从它写一个字，看是不是同一条。
    // 在另一个线程里发：Mac 的一对 socket 只存得下 8 KB，没有人读就一直等
    let sending = std::thread::spawn(move || {
        let mut ours = vec![];
        for id in 0..40 {
            let (a, b) = UnixStream::pair().unwrap();
            if id % 3 == 0 {
                send(&core, &ToNetwork::Moved, &[]).unwrap();
            }
            send(&core, &connect(id), &[b.as_fd()]).unwrap();
            ours.push(a);
        }
        ours
    });
    let mut orders = Orders::<ToNetwork>::new(network);
    let mut next = 0;
    while let Some((order, mut fds)) = orders.read().unwrap() {
        let ToNetwork::Connect { id, .. } = order else {
            assert!(fds.is_empty());
            continue;
        };
        assert_eq!(id, next);
        let mut stream = UnixStream::from(fds.pop().unwrap());
        assert!(fds.is_empty());
        stream.write_all(&[id as u8]).unwrap();
        next += 1;
    }
    assert_eq!(next, 40);
    for (i, mut a) in sending.join().unwrap().into_iter().enumerate() {
        let mut all = vec![];
        // 交过去的那一头用完就关了，这里读得到结尾
        a.read_to_end(&mut all).unwrap();
        assert_eq!(all, [i as u8]);
    }
}

#[test]
fn broken_lines_are_errors() {
    let read = |bytes: &[u8]| {
        let (mut a, b) = UnixStream::pair().unwrap();
        let bytes = bytes.to_vec();
        // 太长的不会读完，那时写的一头出错
        let writing = std::thread::spawn(move || drop(a.write_all(&bytes)));
        let read = Orders::<ToNetwork>::new(b).read();
        writing.join().unwrap();
        read
    };
    let mut no_fd = serde_json::to_vec(&connect(1)).unwrap();
    no_fd.push(b'\n');
    assert!(read(&no_fd).is_err());
    assert!(read(&vec![b' '; MAX_LINE + 5000]).is_err());
    assert!(read(b"{\"moon\":1}\n").is_err());
    assert!(read(b"").unwrap().is_none());

    let heard = |bytes: &[u8]| hear(&mut &bytes[..]).map_err(|e| e.kind());
    use ErrorKind::{InvalidData, UnexpectedEof};
    assert_eq!(heard(b"").unwrap_err(), UnexpectedEof);
    assert_eq!(heard(b"{\"open\":{\"id\":1}}").unwrap_err(), InvalidData);
    assert_eq!(heard(b"{\"open\":1}\n").unwrap_err(), InvalidData);
    assert_eq!(heard(&vec![b' '; 1 << 20]).unwrap_err(), InvalidData);
    assert!(matches!(
        heard(b"{\"open\":{\"id\":1}}\n"),
        Ok(FromNetwork::Open { id: 1 })
    ));
    // 太长的说不出去，不会说半句
    let (a, _b) = UnixStream::pair().unwrap();
    assert!(say(&a, &FromNetwork::Broken("x".repeat(MAX_LINE))).is_err());
}
