//! 安全层：TLS 1.3，两边都出示设备公钥、证明自己有私钥（RFC 7250 的 raw public key，不用证书）。
//! 下面的网络不可信：它能让流断掉，看得到有多少字节，别的都做不到。
//!
//! 两处核对：
//! - 连出去的一方钉死对方的公钥（`Pinned`），不是那一把就不往下；
//! - 接进来的一方一定要对方出示公钥（`Shown`），认不认得由上层决定（listen.rs）。
//!
//! 不恢复以前的会话，也不发 0-RTT：网络能把那样的内容重放一遍。
//! 读和写可以在两个线程里同时进行，也可以只关一个方向。

use std::{
    io::{self, Read, Write},
    net::Shutdown,
    ops::Range,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use ::aws_lc_rs::signature::Ed25519KeyPair;
use rustls::{
    ClientConfig, ClientConnection, Connection, DigitallySignedStruct, DistinguishedName, Error,
    ServerConfig, ServerConnection, SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs, verify_tls13_signature_with_raw_key},
    pki_types::{
        CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
    },
    server::{
        AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::CertifiedKey,
    version::TLS13,
};

use super::{lock, streams::Listed};
pub use crate::devices::DeviceKey;

/// 两边说的是同一种话才往下。以后不兼容的改动换一个。
const PROTOCOL: &[u8] = b"wishledger/1";
/// 核对数字用的，和别的用途分开（RFC 8446 的 exporter）。
const NUMBER: &[u8] = b"EXPORTER-wishledger-pair";
/// 一次从网络读多少。
const CHUNK: usize = 64 << 10;

/// Ed25519 的公钥写成 SPKI 时，前面这些是固定的（RFC 8410）。
const SPKI: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

impl DeviceKey {
    /// 只认 Ed25519，一个字节都不能多。
    fn from_spki(spki: &[u8]) -> Option<Self> {
        spki.strip_prefix(&SPKI)?.try_into().ok().map(Self)
    }
}

/// 这一台自己。私钥只在核心里，不交给网络进程。
pub struct Identity {
    key: DeviceKey,
    shown: Arc<CertifiedKey>,
    signer: Ed25519KeyPair,
    provider: Arc<CryptoProvider>,
}

impl Identity {
    /// 新的一把，返回要存进密钥库的私钥（PKCS#8）。
    pub fn generate() -> Result<(Vec<u8>, Self), String> {
        let random = ::aws_lc_rs::rand::SystemRandom::new();
        let private = Ed25519KeyPair::generate_pkcs8(&random).map_err(|_| "生成不了设备的私钥")?;
        let private = private.as_ref().to_vec();
        let me = Self::load(&private)?;
        Ok((private, me))
    }

    pub fn load(private: &[u8]) -> Result<Self, String> {
        // 出错时不带上内容
        let bad = || "设备的私钥坏了".to_string();
        let key = aws_lc_rs::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(private))
            .map_err(|_| bad())?;
        let spki = key.public_key().ok_or_else(bad)?;
        let public = DeviceKey::from_spki(&spki).ok_or_else(bad)?;
        let signer = Ed25519KeyPair::from_pkcs8(private).map_err(|_| bad())?;
        // 前一种能防以后的量子计算机，两边都有，所以平常就用它
        let kx_groups = vec![
            aws_lc_rs::kx_group::X25519MLKEM768,
            aws_lc_rs::kx_group::X25519,
        ];
        Ok(Self {
            key: public,
            signer,
            shown: Arc::new(CertifiedKey::new(vec![spki.to_vec().into()], key.clone())),
            provider: Arc::new(CryptoProvider {
                kx_groups,
                ..aws_lc_rs::default_provider()
            }),
        })
    }

    pub fn key(&self) -> DeviceKey {
        self.key
    }

    /// 用设备私钥签名。只给 word.rs 用：签的内容开头要写死用途，见那里。
    pub(super) fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.signer.sign(message).as_ref().to_vec()
    }

    /// 出示 `key`，却没有它的私钥，用另一把签名。
    #[cfg(test)]
    pub fn stolen(key: DeviceKey) -> Self {
        let mut me = Self::generate().unwrap().1;
        let spki = [&SPKI[..], &key.0].concat();
        me.shown = Arc::new(CertifiedKey::new(vec![spki.into()], me.shown.key.clone()));
        me
    }

    pub(super) fn to(&self, peer: DeviceKey) -> Result<ClientConfig, Error> {
        let proof = Proof(self.provider.clone());
        let shown = AlwaysResolvesClientRawPublicKeys::new(self.shown.clone());
        let mut c = ClientConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned { peer, proof }))
            .with_client_cert_resolver(Arc::new(shown));
        c.alpn_protocols = vec![PROTOCOL.into()];
        c.resumption = Resumption::disabled();
        c.enable_early_data = false;
        c.enable_sni = false;
        Ok(c)
    }

    fn from(&self) -> Result<ServerConfig, Error> {
        let proof = Proof(self.provider.clone());
        let shown = AlwaysResolvesServerRawPublicKeys::new(self.shown.clone());
        let mut c = ServerConfig::builder_with_provider(self.provider.clone())
            .with_protocol_versions(&[&TLS13])?
            .with_client_cert_verifier(Arc::new(Shown { proof }))
            .with_cert_resolver(Arc::new(shown));
        c.alpn_protocols = vec![PROTOCOL.into()];
        c.session_storage = Arc::new(NoServerSessionStorage {});
        c.send_tls13_tickets = 0;
        c.max_early_data_size = 0;
        Ok(c)
    }
}

/// 对方出示的公钥。
fn shown(end: &CertificateDer, more: &[CertificateDer]) -> Result<DeviceKey, Error> {
    DeviceKey::from_spki(end)
        .filter(|_| more.is_empty())
        .ok_or_else(|| Error::General("对方出示的不是设备公钥".into()))
}

/// 核对签名：证明对方有这把公钥的私钥，而且就是在这一次连接里签的。
#[derive(Debug)]
struct Proof(Arc<CryptoProvider>);

impl Proof {
    fn check(
        &self,
        message: &[u8],
        key: &CertificateDer,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if signed.scheme != SignatureScheme::ED25519 {
            return Err(Error::General("对方的签名不是 Ed25519".into()));
        }
        let algorithms = &self.0.signature_verification_algorithms;
        let key = SubjectPublicKeyInfoDer::from(key.as_ref());
        verify_tls13_signature_with_raw_key(message, &key, signed, algorithms)
    }
}

/// 连出去时：对方必须就是这一台。
#[derive(Debug)]
struct Pinned {
    peer: DeviceKey,
    proof: Proof,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        more: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        match shown(end, more)? == self.peer {
            true => Ok(ServerCertVerified::assertion()),
            false => Err(WRONG),
        }
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("只用 TLS 1.3".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.proof.check(message, key, signed)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// 不是要连的那一台。
const WRONG: Error =
    Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure);

/// 接进来时：一定要出示公钥并证明有私钥。是不是认得的，之后由上层看 `Secure::peer`。
#[derive(Debug)]
struct Shown {
    proof: Proof,
}

impl ClientCertVerifier for Shown {
    fn client_auth_mandatory(&self) -> bool {
        true
    }
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        end: &CertificateDer<'_>,
        more: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        shown(end, more)?;
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("只用 TLS 1.3".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.proof.check(message, key, signed)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// 没有建成安全的流。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsafe {
    /// 那一头不是要连的那台设备：地址换了主人，或有人冒充
    WrongDevice,
    /// 接了，没有谈完就断了
    Cut,
    /// 太慢、不出示公钥，或证明不了
    Failed(String),
}

impl std::fmt::Display for Unsafe {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::WrongDevice => f.write_str("连到的不是要找的那台设备"),
            Self::Cut => f.write_str("对方断开了"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl From<io::Error> for Unsafe {
    fn from(e: io::Error) -> Self {
        if let Some(tls) = e.get_ref().and_then(|x| x.downcast_ref::<Error>()) {
            return match tls {
                e if *e == WRONG => Self::WrongDevice,
                Error::NoCertificatesPresented => Self::Failed("对方没有出示设备公钥".into()),
                e => Self::Failed(format!("安全连接建不起来：{e}")),
            };
        }
        match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                Self::Failed("对方太久没有回应".into())
            }
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe => Self::Cut,
            _ => Self::Failed(format!("安全连接建不起来：{e}")),
        }
    }
}

impl From<Error> for Unsafe {
    fn from(e: Error) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, e).into()
    }
}

/// 一条加了密、两边都核对过的流。
pub struct Secure {
    /// 那一头是谁，已经证明过
    pub peer: DeviceKey,
    pub reading: Reading,
    pub writing: Writing,
}

/// 连到一台认得的设备。返回了不等于对方也接受，要等它说话才知道（purpose.rs）。
pub fn connect(
    stream: UnixStream,
    me: &Identity,
    peer: DeviceKey,
    within: Duration,
) -> Result<Secure, Unsafe> {
    // 不发出去，也不核对，只是接口要一个
    let name = ServerName::try_from("device.invalid").expect("固定的名字");
    let tls = ClientConnection::new(Arc::new(me.to(peer)?), name)?;
    let s = shake(stream, tls.into(), within)?;
    match s.peer == peer {
        true => Ok(s),
        false => Err(Unsafe::WrongDevice),
    }
}

/// 接一个连过来的。
pub fn accept(stream: UnixStream, me: &Identity, within: Duration) -> Result<Secure, Unsafe> {
    let tls = ServerConnection::new(Arc::new(me.from()?))?;
    shake(stream, tls.into(), within)
}

fn shake(stream: UnixStream, mut tls: Connection, within: Duration) -> Result<Secure, Unsafe> {
    let mut timed = Timed(&stream, Some(Instant::now() + within));
    while tls.is_handshaking() {
        tls.complete_io(&mut timed)?;
    }
    if tls.alpn_protocol() != Some(PROTOCOL) {
        return Err(Unsafe::Failed("那台设备说的不是这种话".into()));
    }
    let peer = match tls.peer_certificates() {
        Some([key]) => shown(key, &[])?,
        _ => return Err(Error::NoCertificatesPresented.into()),
    };
    let shared = Arc::new(Shared {
        tls: Mutex::new(tls),
        socket: stream,
        listed: OnceLock::new(),
    });
    Ok(Secure {
        peer,
        reading: Reading {
            shared: shared.clone(),
            raw: vec![0; CHUNK].into(),
            left: 0..0,
            until: None,
        },
        writing: Writing {
            shared,
            out: vec![],
            until: None,
            over: false,
        },
    })
}

impl Secure {
    /// 之后读和写都要在这之前做完；空的是不限。
    pub fn until(&mut self, t: Option<Instant>) {
        self.reading.until = t;
        self.writing.until = t;
    }

    /// 4 位数字，两头算出来一样，别人不知道也改不了：由这一次连接自己的密钥算出来，每次连都不同。
    /// 配对时两边都显示，用户看一眼就知道连着的是不是手上那一台。
    pub fn number(&self) -> String {
        let tls = lock(&self.reading.shared.tls);
        let out = tls.export_keying_material([0; 8], NUMBER, None);
        let n = u64::from_be_bytes(out.expect("已经连好了"));
        format!("{:04}", n % 10_000)
    }

    /// 没有东西等着读，也没有断。问完留着的流再用之前看一眼。
    pub fn quiet(&self) -> bool {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let mut fds = [PollFd::new(&self.reading.shared.socket, PollFlags::IN)];
        let now = Timespec::default();
        self.reading.left.is_empty() && matches!(poll(&mut fds, Some(&now)), Ok(0))
    }

    /// 对方好好说完了，没有别的话。只在不 `quiet` 时问，很快就知道。
    pub(super) fn ended(&mut self) -> bool {
        self.reading.until = Some(Instant::now() + Duration::from_millis(100));
        matches!(self.reading.read(&mut [0]), Ok(0))
    }

    /// 从别处断开它用的。
    pub(crate) fn cut(&self) -> Cut {
        Cut(Arc::downgrade(&self.reading.shared))
    }

    /// 登记过了，见 streams.rs。
    pub(super) fn list(&self, listed: Listed) {
        let _ = self.reading.shared.listed.set(listed);
    }
}

/// 从别处断开一条流，两个方向都断：正等着它的马上得到错误，对方看到的是没说完就断了。
#[derive(Clone)]
pub(crate) struct Cut(Weak<Shared>);

impl Cut {
    pub fn cut(&self) {
        if let Some(s) = self.0.upgrade() {
            let _ = s.socket.shutdown(Shutdown::Both);
        }
    }

    /// 不再听了：正等着它说话的醒来，还能好好说完。
    pub fn hush(&self) {
        if let Some(s) = self.0.upgrade() {
            let _ = s.socket.shutdown(Shutdown::Read);
        }
    }
}

struct Shared {
    /// 只在加密、解密的一会儿锁着，**绝不拿着它等网络**：一个线程等着读时，另一个照样能写。
    tls: Mutex<Connection>,
    socket: UnixStream,
    /// 两半都丢掉时才没有，单子上的那一行跟着划掉
    listed: OnceLock<Listed>,
}

/// 读的一半。
pub struct Reading {
    shared: Arc<Shared>,
    /// 从网络收到、还没解密的
    raw: Box<[u8]>,
    left: Range<usize>,
    until: Option<Instant>,
}

/// 写的一半。没有 `finish` 就丢掉，对方看到的是没说完就断了。
pub struct Writing {
    shared: Arc<Shared>,
    /// 加密好、正要发的
    out: Vec<u8>,
    until: Option<Instant>,
    over: bool,
}

impl Reading {
    pub fn until(&mut self, t: Option<Instant>) {
        self.until = t;
    }
}

impl Read for Reading {
    /// 读到 0 是对方说完了；没说完就断是 `UnexpectedEof`。
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let mut tls = lock(&self.shared.tls);
            match tls.reader().read(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                done => return done,
            }
            if !self.left.is_empty() {
                self.left.start += tls.read_tls(&mut &self.raw[self.left.clone()])?;
                // 出错时排着的警告不在这里发：写的事只由写的一半做
                tls.process_new_packets()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                continue;
            }
            drop(tls);
            let n = Timed(&self.shared.socket, self.until).read(&mut self.raw)?;
            self.left = 0..n;
            if n == 0 {
                // 告诉它断了，下一圈由它说是不是说完了才断的
                lock(&self.shared.tls).read_tls(&mut io::empty())?;
            }
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        let _ = self.shared.socket.shutdown(Shutdown::Read);
    }
}

impl Writing {
    pub fn until(&mut self, t: Option<Instant>) {
        self.until = t;
    }

    /// 说完了：对方会读到结尾。对方还能接着说，读的一半照样能读。
    pub fn finish(mut self) -> io::Result<()> {
        let mut tls = lock(&self.shared.tls);
        tls.send_close_notify();
        let queued = drain(&mut tls, &mut self.out);
        drop(tls);
        queued?;
        self.push()?;
        self.over = true;
        self.shared.socket.shutdown(Shutdown::Write)
    }

    /// 加密的次序就是发的次序：写的一半只有一个。
    fn push(&mut self) -> io::Result<()> {
        let sent = Timed(&self.shared.socket, self.until).write_all(&self.out);
        self.out.clear();
        if sent.is_err() {
            // 只发了半条，后面的对方都解不开了
            self.over = true;
            let _ = self.shared.socket.shutdown(Shutdown::Write);
        }
        sent
    }
}

/// 加密好的取出来。
fn drain(tls: &mut Connection, out: &mut Vec<u8>) -> io::Result<()> {
    while tls.wants_write() {
        tls.write_tls(out)?;
    }
    Ok(())
}

impl Write for Writing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.over {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let mut tls = lock(&self.shared.tls);
        // 一次最多收 64 KB，剩下的由调用的人再写
        let n = tls.writer().write(buf);
        let queued = drain(&mut tls, &mut self.out);
        drop(tls);
        let n = n.and_then(|n| queued.map(|()| n))?;
        self.push()?;
        Ok(n)
    }
    /// 每次写都发出去了。
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        if !self.over {
            let _ = self.shared.socket.shutdown(Shutdown::Write);
        }
    }
}

/// 到时间就出错的 socket。两个方向各有各的时限，互不影响。
struct Timed<'a>(&'a UnixStream, Option<Instant>);

impl Timed<'_> {
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.1.map(|t| t.saturating_duration_since(Instant::now()));
        match left {
            Some(d) if d.is_zero() => Err(io::ErrorKind::TimedOut.into()),
            d => Ok(d),
        }
    }
}

/// 对方关了以后，Mac 不让再改时限（`EINVAL`）。这时读写都不会等：读得到已经送到的，再是结尾；写会出错。
fn set(limit: io::Result<()>) -> io::Result<()> {
    match limit {
        Err(e) if cfg!(target_vendor = "apple") && e.kind() == io::ErrorKind::InvalidInput => {
            Ok(())
        }
        r => r,
    }
}

fn slow(e: io::Error) -> io::Error {
    match e.kind() {
        io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
        _ => e,
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            set(self.0.set_read_timeout(self.left()?))?;
            match (&mut &*self.0).read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => return r.map_err(slow),
            }
        }
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            set(self.0.set_write_timeout(self.left()?))?;
            match (&mut &*self.0).write(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => return r.map_err(slow),
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
