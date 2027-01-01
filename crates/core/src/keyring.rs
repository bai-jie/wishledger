//! 系统的钥匙串：只放一把主密钥，密钥库的值用它加密后仍在 `secrets.json`（见 `secrets.rs`）。
//!
//! 钥匙串可能弹窗、很久才回应，或者根本没有，所以都在另一个线程里问，最多等 `WAIT`。
//! 主密钥取到后留在内存里。它和别的密钥一样，不能进回复、错误信息、账本和进程参数。

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Condvar, Mutex, MutexGuard, mpsc},
    time::{Duration, Instant},
};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;

/// 钥匙串用不了的原因。文字是给用户看的，不能带上钥匙串里的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// 这里没有钥匙串
    Missing(String),
    /// 锁着，又没有桌面可以弹窗问用户
    NoDesktop(String),
    /// 锁着，用户没有解锁。用户自己再点之前不再问，免得一直弹窗
    Refused(String),
    /// 这一次没成，过一会儿可以再试
    Failed(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (Self::Missing(m) | Self::NoDesktop(m) | Self::Refused(m) | Self::Failed(m)) = self;
        f.write_str(m)
    }
}

/// 一个钥匙串。可以弹窗、可以很久才返回；调用方不会在重要的线程里等它。
/// 桌面系统的在 `system` 里；别的系统（如 Android）由外壳实现，放进 `SystemOptions::keyring`。
pub trait Keyring: Send + Sync {
    /// `name` 是我们起的名字，不保密。没有存过是 `None`。
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, Trouble>;
    fn put(&self, name: &str, value: &[u8]) -> Result<(), Trouble>;
    /// 没有也算成功。
    fn remove(&self, name: &str) -> Result<(), Trouble>;
}

/// 没有钥匙串。
pub struct NoKeyring;

impl NoKeyring {
    fn trouble() -> Trouble {
        Trouble::Missing("这里没有能用的钥匙串".into())
    }
}

impl Keyring for NoKeyring {
    fn get(&self, _: &str) -> Result<Option<Vec<u8>>, Trouble> {
        Err(Self::trouble())
    }
    fn put(&self, _: &str, _: &[u8]) -> Result<(), Trouble> {
        Err(Self::trouble())
    }
    fn remove(&self, _: &str) -> Result<(), Trouble> {
        Err(Self::trouble())
    }
}

/// 这个系统自己的钥匙串。
pub fn system() -> Arc<dyn Keyring> {
    #[cfg(target_os = "linux")]
    return Arc::new(linux::SecretService);
    #[cfg(target_os = "macos")]
    return Arc::new(mac::Keychain);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Arc::new(NoKeyring);
}

/// 主密钥。没有 `Debug`，免得写进日志。
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MasterKey([u8; 32]);

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| format!("取不到随机数：{e}"))?;
    Ok(b)
}

impl MasterKey {
    fn aead(&self) -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &self.0).expect("长度是对的"))
    }

    /// `bound`：和内容绑在一起的，解开时要一样。
    pub(crate) fn seal(&self, bound: &str, text: &str) -> Result<Vec<u8>, String> {
        let nonce = random::<NONCE_LEN>()?;
        let mut b = text.as_bytes().to_vec();
        self.aead()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(bound.as_bytes()),
                &mut b,
            )
            .map_err(|_| "加密没有成功")?;
        Ok([&nonce[..], &b].concat())
    }

    pub(crate) fn open(&self, bound: &str, sealed: &[u8]) -> Option<String> {
        let (nonce, body) = sealed.split_first_chunk::<NONCE_LEN>()?;
        let mut b = body.to_vec();
        let text = self
            .aead()
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                Aad::from(bound.as_bytes()),
                &mut b,
            )
            .ok()?;
        String::from_utf8(text.to_vec()).ok()
    }
}

/// 等钥匙串多久。比网页和命令行等一条命令的时间短，存的时候可能要等两次。
pub(crate) const WAIT: Duration = Duration::from_secs(25);
/// 没成之后，隔多久才再问：不能让每个请求都等一遍。
const AGAIN: Duration = Duration::from_secs(30);

#[derive(Default)]
struct State {
    /// 取到过的
    known: BTreeMap<String, MasterKey>,
    /// 钥匙串里没有的，和什么时候查的
    gone: BTreeMap<String, Instant>,
    /// 从什么时候开始问的，还没有答复
    asking: Option<Instant>,
    trouble: Option<(Trouble, Instant)>,
    /// 系统正在退出，谁也不等了
    closed: bool,
}

/// 没等到答复。解锁得晚一点也算数，所以不说“没有解锁”。
fn no_answer() -> Trouble {
    Trouble::Failed("钥匙串还没有回应，可能在等你解锁".into())
}

fn closing() -> Trouble {
    Trouble::Failed("系统正在退出".into())
}

/// 向钥匙串要主密钥，并记住要到的。
pub(crate) struct Keys {
    keyring: Arc<dyn Keyring>,
    state: Arc<(Mutex<State>, Condvar)>,
    wait: Duration,
}

impl Keys {
    pub(crate) fn new(keyring: Arc<dyn Keyring>, wait: Duration) -> Self {
        Self {
            keyring,
            state: Arc::default(),
            wait,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.0.lock().unwrap()
    }

    /// 取这把主密钥。`user`：用户刚点了什么，可以再弹窗；否则取消过就不再问。
    /// 几个请求同时要，只问一次。
    pub(crate) fn get(&self, name: &str, user: bool) -> Result<Option<MasterKey>, Trouble> {
        let mut s = self.lock();
        if user {
            s.trouble = None;
            s.gone.clear();
            // 上次问的早就该有答复了，不等它
            if s.asking.is_some_and(|t| t.elapsed() >= self.wait) {
                s.asking = None;
            }
        }
        loop {
            if let Some(k) = s.known.get(name) {
                return Ok(Some(k.clone()));
            }
            if s.closed {
                return Err(closing());
            }
            // 过一会儿再找：可能刚找回来
            if s.gone.get(name).is_some_and(|t| t.elapsed() < AGAIN) {
                return Ok(None);
            }
            if let Some((t, at)) = &s.trouble
                && (matches!(t, Trouble::Refused(_)) || at.elapsed() < AGAIN)
            {
                return Err(t.clone());
            }
            let since = match s.asking {
                Some(t) => t,
                None => {
                    let now = Instant::now();
                    s.asking = Some(now);
                    self.ask(name, now);
                    now
                }
            };
            let left = self.wait.saturating_sub(since.elapsed());
            if left.is_zero() {
                return Err(no_answer());
            }
            s = self.state.1.wait_timeout(s, left).unwrap().0;
        }
    }

    /// 在另一个线程里问。没人等了也照样记下结果：用户可能过一会儿才解锁。
    fn ask(&self, name: &str, started: Instant) {
        let (keyring, state, name) = (self.keyring.clone(), self.state.clone(), name.to_string());
        std::thread::spawn(move || {
            let r = keyring
                .get(&name)
                .and_then(|k| match k.map(<[u8; 32]>::try_from) {
                    None => Ok(None),
                    Some(Ok(k)) => Ok(Some(MasterKey(k))),
                    Some(Err(_)) => Err(Trouble::Failed("钥匙串里存的主密钥不对".into())),
                });
            let mut s = state.0.lock().unwrap();
            // 用户又点过一次时，这次已经不是当前的了：晚到的成功算数，失败不算
            let current = s.asking == Some(started);
            if current {
                s.asking = None;
            }
            match r {
                Ok(Some(k)) => {
                    s.gone.remove(&name);
                    s.known.insert(name, k);
                    s.trouble = None;
                }
                Ok(None) if current => {
                    s.gone.insert(name, Instant::now());
                    s.trouble = None;
                }
                Err(t) if current => s.trouble = Some((t, Instant::now())),
                _ => {}
            }
            state.1.notify_all();
        });
    }

    /// 新建一把，存进钥匙串，读出来核对过才算。返回它的名字。
    pub(crate) fn create(&self) -> Result<(String, MasterKey), Trouble> {
        let failed = Trouble::Failed;
        let name = crate::builtin::changes::hex(&random::<8>().map_err(failed)?);
        let key = MasterKey(random().map_err(failed)?);
        let (keyring, n, k) = (self.keyring.clone(), name.clone(), key.clone());
        let (send, done) = mpsc::channel();
        std::thread::spawn(move || {
            let put = keyring.put(&n, &k.0).and_then(|()| match keyring.get(&n)? {
                Some(b) if b == k.0 => Ok(()),
                _ => Err(Trouble::Failed("存进钥匙串后读不出来".into())),
            });
            // 没有人等了：不会有人用它
            if send.send(put).is_err() {
                let _ = keyring.remove(&n);
            }
        });
        let until = Instant::now() + self.wait;
        loop {
            match done.recv_timeout(Duration::from_millis(100).min(self.wait)) {
                Ok(r) => break r?,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(no_answer()),
                Err(_) if self.lock().closed => return Err(closing()),
                Err(_) if Instant::now() >= until => return Err(no_answer()),
                Err(_) => {}
            }
        }
        self.lock().known.insert(name.clone(), key.clone());
        Ok((name, key))
    }

    /// 已经取到的，不去问钥匙串。`Some(None)`：钥匙串里没有。
    pub(crate) fn peek(&self, name: &str) -> Option<Option<MasterKey>> {
        let s = self.lock();
        match s.known.get(name) {
            Some(k) => Some(Some(k.clone())),
            None => s.gone.contains_key(name).then_some(None),
        }
    }

    /// 现在为什么取不到；还在等答复也算。没问过、取到了就没有。
    pub(crate) fn trouble(&self) -> Option<Trouble> {
        let s = self.lock();
        match s.asking {
            Some(_) => Some(no_answer()),
            None => s.trouble.as_ref().map(|(t, _)| t.clone()),
        }
    }

    /// 系统要退出：叫醒正在等的，之后也不再等。
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.state.1.notify_all();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// 假的钥匙串。测试绝不碰真的。
    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) items: Mutex<BTreeMap<String, Vec<u8>>>,
        pub(crate) trouble: Mutex<Option<Trouble>>,
        /// 每次要等多久才回应
        pub(crate) slow: Mutex<Duration>,
        /// 问过几次
        pub(crate) asked: AtomicUsize,
    }

    impl Fake {
        fn pass(&self) -> Result<(), Trouble> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let slow = *self.slow.lock().unwrap();
            std::thread::sleep(slow);
            self.trouble.lock().unwrap().clone().map_or(Ok(()), Err)
        }
    }

    impl Keyring for Fake {
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>, Trouble> {
            self.pass()?;
            Ok(self.items.lock().unwrap().get(name).cloned())
        }
        fn put(&self, name: &str, value: &[u8]) -> Result<(), Trouble> {
            self.pass()?;
            self.items.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), Trouble> {
            self.pass()?;
            self.items.lock().unwrap().remove(name);
            Ok(())
        }
    }

    #[test]
    fn sealed_text_opens_only_where_it_belongs() {
        let k = MasterKey([7; 32]);
        let a = k.seal("a", "sk-value").unwrap();
        assert_ne!(a, k.seal("a", "sk-value").unwrap());
        assert_eq!(k.open("a", &a).as_deref(), Some("sk-value"));
        assert_eq!(k.open("b", &a), None);
        assert_eq!(MasterKey([8; 32]).open("a", &a), None);
        let mut bad = a.clone();
        bad[NONCE_LEN] ^= 1;
        assert_eq!(k.open("a", &bad), None);
        assert_eq!(k.open("a", &a[..5]), None);
    }

    #[test]
    fn a_refusal_is_not_asked_again_until_the_user_acts() {
        let f = Arc::new(Fake::default());
        let k = Keys::new(f.clone(), WAIT);
        let (name, key) = k.create().unwrap();
        // 重新启动后
        let k = Keys::new(f.clone(), WAIT);
        let no = Trouble::Refused("锁着".into());
        *f.trouble.lock().unwrap() = Some(no.clone());
        let before = f.asked.load(Ordering::SeqCst);
        for _ in 0..3 {
            assert!(k.get(&name, false).is_err_and(|t| t == no));
        }
        assert_eq!(f.asked.load(Ordering::SeqCst), before + 1);
        *f.trouble.lock().unwrap() = None;
        assert!(k.get(&name, false).is_err());
        assert!(k.get(&name, true).unwrap() == Some(key.clone()));
        // 之后锁上也不影响
        *f.trouble.lock().unwrap() = Some(no);
        assert!(k.get(&name, false).unwrap() == Some(key));
        assert!(k.trouble().is_none());
    }

    #[test]
    fn a_silent_keyring_holds_nobody_up_and_may_answer_late() {
        let f = Arc::new(Fake::default());
        let (name, _) = Keys::new(f.clone(), WAIT).create().unwrap();
        *f.slow.lock().unwrap() = Duration::from_millis(600);
        let k = Arc::new(Keys::new(f.clone(), Duration::from_millis(100)));
        let before = f.asked.load(Ordering::SeqCst);
        let all: Vec<_> = (0..4)
            .map(|_| {
                let (k, name) = (k.clone(), name.clone());
                std::thread::spawn(move || k.get(&name, false).is_err())
            })
            .collect();
        assert!(all.into_iter().all(|t| t.join().unwrap()));
        assert_eq!(f.asked.load(Ordering::SeqCst), before + 1, "只问一次");
        // 后来的不用再等
        let t = Instant::now();
        assert!(k.get(&name, false).is_err() && t.elapsed() < Duration::from_millis(90));
        std::thread::sleep(Duration::from_millis(700));
        assert!(k.get(&name, false).unwrap().is_some(), "晚一点解锁也算数");
    }

    #[test]
    fn an_old_refusal_does_not_hide_a_new_success() {
        let f = Arc::new(Fake::default());
        let (name, _) = Keys::new(f.clone(), WAIT).create().unwrap();
        let k = Keys::new(f.clone(), Duration::from_millis(100));
        // 第一次弹窗晾着，最后取消
        *f.slow.lock().unwrap() = Duration::from_millis(500);
        assert!(k.get(&name, true).is_err());
        assert_eq!(k.trouble(), Some(no_answer()), "没等到也要说");
        *f.slow.lock().unwrap() = Duration::ZERO;
        assert!(k.get(&name, true).unwrap().is_some());
        *f.trouble.lock().unwrap() = Some(Trouble::Refused("锁着".into()));
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(k.trouble(), None);
    }

    #[test]
    fn closing_wakes_whoever_waits() {
        let f = Arc::new(Fake::default());
        *f.slow.lock().unwrap() = Duration::from_secs(3);
        let k = Arc::new(Keys::new(f, WAIT));
        let t = Instant::now();
        let (a, b) = (k.clone(), k.clone());
        let a = std::thread::spawn(move || a.get("x", false).is_err());
        let b = std::thread::spawn(move || b.create().is_err());
        std::thread::sleep(Duration::from_millis(50));
        k.close();
        assert!(a.join().unwrap() && b.join().unwrap());
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_key_nobody_waited_for_is_taken_back() {
        let f = Arc::new(Fake::default());
        *f.slow.lock().unwrap() = Duration::from_millis(100);
        let k = Keys::new(f.clone(), Duration::from_millis(20));
        assert!(k.create().is_err());
        std::thread::sleep(Duration::from_millis(600));
        // 机器忙的时候要更久
        let t = Instant::now();
        while !f.items.lock().unwrap().is_empty() {
            assert!(t.elapsed() < Duration::from_secs(10), "没有收回");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
