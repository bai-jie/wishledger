use std::{net::TcpListener, thread::JoinHandle};

use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivateKeyDer};

use super::*;
use crate::contract_value::unbase64;

/// 只给这里用的假机构，发了一张 `imap.example.com` 的证书，到 2126 年。
const CA: &str = "\
    MIIBkDCCATegAwIBAgIUVvTsWpZTVlRBkML8QkkfS3vRbokwCgYIKoZIzj0EAwIwHTEbMBkGA1UEAwwSd2lzaGxl\
    ZGdlciB0ZXN0IENBMCAXDTI2MTIzMDIxNTIwNFoYDzIxMjYxMjA2MjE1MjA0WjAdMRswGQYDVQQDDBJ3aXNobGVk\
    Z2VyIHRlc3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASbuTweVVWgRYd5ih8B+GCwMoML1+WKflBjS/8q\
    i1VpcAzHjgfP/7Pxre4JdoP5aSbjS+ePJFIKCUHXdE4KvBCJo1MwUTAdBgNVHQ4EFgQUP2ynaIVqI+9lwHHbj76S\
    6NPAZZAwHwYDVR0jBBgwFoAUP2ynaIVqI+9lwHHbj76S6NPAZZAwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQD\
    AgNHADBEAiANUMdKKS7wRsq+rTnfqt0yHNzzDsSaPGRblPyxCBOZLQIgdkKOznpTlCnLYbA5A1LTrvdbSAj44tWR\
    6YL6eXnTc4A=";
/// 它发的证书。
const LEAF: &str = "\
    MIIBuzCCAWGgAwIBAgIUQuHVvp7Qllfc102HIa40IIRHqvAwCgYIKoZIzj0EAwIwHTEbMBkGA1UEAwwSd2lzaGxl\
    ZGdlciB0ZXN0IENBMCAXDTI2MTIzMDIxNTIwNFoYDzIxMjYxMjA2MjE1MjA0WjAbMRkwFwYDVQQDDBBpbWFwLmV4\
    YW1wbGUuY29tMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE+8tA1NDn/mGMitIrYQFv+V011/kIz0aFcp05vjsO\
    CIuotLxLjNOlRC5LHclMxoa6Ms+hNVAKiQduGjxZeKGbs6N/MH0wGwYDVR0RBBQwEoIQaW1hcC5leGFtcGxlLmNv\
    bTAJBgNVHRMEAjAAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0GA1UdDgQWBBTZHzyyYQWCKxtWyPuN9oCBATdwxjAf\
    BgNVHSMEGDAWgBQ/bKdohWoj72XAcduPvpLo08BlkDAKBggqhkjOPQQDAgNIADBFAiEAvipgFopc01PhZFxejoc4\
    Z+IIS6Arpmpqu4MC8eQ1yZ8CIBUKSFGR5ZOGUTvnpSlDvct9CKFRplsbSX8P1yHcfkDa";
/// 证书的私钥：公开的，除了这里没有地方信任它。
const KEY: &str = "\
    MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg88lv0wCOY9wBJ5yYEDjtkZPfj7iw6m7HdSGznzMv\
    QZyhRANCAAT7y0DU0Of+YYyK0ithAW/5XTXX+QjPRoVynTm+Ow4Ii6i0vEuM06VELksdyUzGhroyz6E1UAqJB24a\
    PFl4oZuz";

const FREE: Stop<'static> = &|| None;

fn soon() -> Wait<'static> {
    Wait::new(Duration::from_secs(20), FREE)
}

fn der(s: &str) -> Vec<u8> {
    unbase64(s).unwrap()
}

/// 只接一条连接的加密服务器。
fn server(then: fn(StreamOwned<ServerConnection, TcpStream>)) -> (TcpStream, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let t = std::thread::spawn(move || {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let key = PrivateKeyDer::try_from(der(KEY)).unwrap();
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der(LEAF).into()], key)
            .unwrap();
        let conn = ServerConnection::new(Arc::new(config)).unwrap();
        then(StreamOwned::new(conn, listener.accept().unwrap().0));
    });
    (connect(&[addr], soon()).unwrap(), t)
}

fn ours() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(der(CA).into()).unwrap();
    trusting(roots)
}

#[test]
fn talks_over_tls_in_pieces() {
    let (socket, t) = server(|mut s| {
        let mut b = [0; 7];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hello\r\n");
        for part in ["* on", "e\r", "\n* two\n12", "345rest"] {
            s.write_all(part.as_bytes()).unwrap();
            s.flush().unwrap();
            // 比 `POLL` 久：等的那一边会到时间再接着等
            std::thread::sleep(Duration::from_millis(250));
        }
        s.write_all(&[b'x'; 300_000]).unwrap();
        s.write_all(b"\r\n").unwrap();
    });
    let tls = secure(socket, "imap.example.com", ours(), soon()).unwrap();
    let mut c = Conn::new(Stream::Tls(Box::new(tls)));
    c.budget = 400_000;
    c.send(b"hello\r\n", soon()).unwrap();
    assert_eq!(c.line(soon()).unwrap(), b"* one");
    assert_eq!(c.line(soon()).unwrap(), b"* two");
    assert_eq!(c.bytes(5, true, soon()).unwrap(), b"12345");
    assert_eq!(c.bytes(4, false, soon()).unwrap(), b"");
    assert_eq!(c.line(soon()).unwrap().len(), 300_000);
    t.join().unwrap();
    assert!(matches!(c.line(soon()), Err(MailError::Offline(_))));
}

#[test]
fn only_the_right_certificate_will_do() {
    let try_it = |host: &str, config| {
        let (socket, t) = server(|mut s| {
            let _ = s.read(&mut [0; 1]);
        });
        let r = secure(socket, host, config, soon()).map(|_| ());
        let _ = t.join();
        r.map_err(|e| e.to_string())
    };
    assert_eq!(try_it("imap.example.com", ours()), Ok(()));
    let e = try_it("imap.example.org", ours()).unwrap_err();
    assert!(e.contains("不是这个服务器的"), "{e}");
    let e = try_it("imap.example.com", config()).unwrap_err();
    assert!(e.contains("不是公认的机构发的"), "{e}");
}

#[test]
fn not_a_tls_server_and_limits() {
    let plain = |say: &'static [u8]| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut s = listener.accept().unwrap().0;
            let _ = s.write_all(say);
            std::thread::sleep(Duration::from_millis(500));
        });
        connect(&[addr], soon()).unwrap()
    };
    let e = secure(plain(b"* OK ready\r\n"), "imap.example.com", ours(), soon());
    let e = e.err().unwrap().to_string();
    assert!(e.contains("不能用加密连接"), "{e}");
    let e = secure(plain(b""), "imap.example.com", ours(), soon());
    assert!(matches!(e, Err(MailError::Offline(_))));
    // 说得比答应的多
    let mut c = Conn::new(Stream::Plain(plain(&[b'x'; 100_000])));
    c.budget = 50_000;
    assert!(matches!(c.line(soon()), Err(MailError::Failed(_))));
    // 没有人听的端口
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let e = connect(&[addr], soon()).unwrap_err().to_string();
    assert!(e.contains("拒绝了连接"), "{e}");
}

/// 说好有一条 16 KB 的记录，再一个字节一个字节地给，给 6 秒。
fn drip(s: &mut TcpStream, kind: u8) {
    let _ = s.write_all(&[kind, 3, 3, 0x40, 0]);
    let end = Instant::now() + Duration::from_secs(6);
    while Instant::now() < end && s.write_all(&[0]).is_ok() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 到了时间、要停下，都马上回来，不等这条记录凑齐。
fn gives_up(mut f: impl FnMut(Wait) -> Option<MailError>) {
    let start = Instant::now();
    let e = f(Wait::new(Duration::from_millis(600), FREE));
    assert!(matches!(e, Some(MailError::Offline(_))), "{e:?}");
    assert!(start.elapsed() < Duration::from_secs(3));
    let start = Instant::now();
    let stop = || (start.elapsed() > Duration::from_millis(300)).then(|| "停".to_string());
    let e = f(Wait::new(Duration::from_secs(20), &stop));
    assert_eq!(e, Some(MailError::Stopped("停".into())));
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_byte_at_a_time_in_the_handshake_does_not_hold_us() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in listener.incoming().take(2) {
            std::thread::spawn(|| drip(&mut s.unwrap(), 22));
        }
    });
    gives_up(|wait| {
        let socket = connect(&[addr], soon()).unwrap();
        secure(socket, "imap.example.com", ours(), wait).err()
    });
}

#[test]
fn a_byte_at_a_time_after_the_handshake_does_not_hold_us() {
    let (socket, _) = server(|mut s| {
        s.write_all(b"* OK ready\r\n").unwrap();
        s.flush().unwrap();
        drip(&mut s.sock, 23);
    });
    let tls = secure(socket, "imap.example.com", ours(), soon()).unwrap();
    let mut c = Conn::new(Stream::Tls(Box::new(tls)));
    c.budget = 100_000;
    assert_eq!(c.line(soon()).unwrap(), b"* OK ready");
    gives_up(|wait| c.line(wait).err());
}
