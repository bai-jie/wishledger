//! Secret Service（`org.freedesktop.secrets`）：KDE 的 KWallet 和 GNOME 的钥匙串都支持。
//! 主密钥经会话的 D-Bus 明文传：能旁听它的程序本来就能直接问钥匙串要。

use std::{
    collections::HashMap,
    future::poll_fn,
    pin::pin,
    sync::{Arc, Mutex, mpsc},
    task::{Poll, Waker},
    time::Duration,
};

use zbus::{
    Connection, DBusError, OwnedObjectPath, OwnedVariant, Proxy, Variant, block_on,
    connection::Builder, export::futures_core::Stream,
};

use super::{Keyring, Trouble};

const BUS: &str = "org.freedesktop.secrets";
const SERVICE: &str = "/org/freedesktop/secrets";
/// 弹窗之外的每一步，最多等多久。
const STEP: Duration = Duration::from_secs(8);
/// 弹窗最多留多久。早就没有人等了，但晚一点解锁也算数。
const PROMPT: Duration = Duration::from_secs(600);

pub(super) struct SecretService;

/// 会话、参数、值、类型。
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn attributes(name: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "wishledger"), ("master-key", name)])
}

/// 只写出错的种类，不带上对方的话。
fn failed(what: &str, e: zbus::Error) -> Trouble {
    let why = match &e {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        // 对方答的错误，名字是 D-Bus 自己定的那些时在这里
        zbus::Error::FDO(e) => e.name().to_string(),
        zbus::Error::InputOutput(e) => e.to_string(),
        _ => "D-Bus 出错".into(),
    };
    match why.as_str() {
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner" => {
            Trouble::Missing("桌面没有提供钥匙串（Secret Service）".into())
        }
        "org.freedesktop.Secret.Error.IsLocked" => locked(),
        _ => Trouble::Failed(format!("{what}没有成功（{why}）")),
    }
}

fn locked() -> Trouble {
    Trouble::Refused("钥匙串锁着，没有解锁".into())
}

/// 有没有桌面可以弹出解锁的窗口。经 ssh 登录时也可能有 D-Bus。
fn has_desktop() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
}

/// 定时器：时间到了叫醒正在等的。丢掉它，线程就跟着结束。
struct Timer {
    state: Arc<Mutex<(bool, Option<Waker>)>>,
    _stop: mpsc::Sender<()>,
}

impl Timer {
    fn new(after: Duration) -> Self {
        let state = Arc::new(Mutex::new((false, None::<Waker>)));
        let (stop, stopped) = mpsc::channel();
        let s = state.clone();
        std::thread::spawn(move || {
            if stopped.recv_timeout(after) == Err(mpsc::RecvTimeoutError::Timeout) {
                let mut s = s.lock().unwrap();
                s.0 = true;
                if let Some(w) = s.1.take() {
                    w.wake();
                }
            }
        });
        Self { state, _stop: stop }
    }

    fn is_up(&self, waker: &Waker) -> bool {
        let mut s = self.state.lock().unwrap();
        s.1 = Some(waker.clone());
        s.0
    }
}

struct Session {
    bus: Connection,
    service: Proxy<'static>,
    session: OwnedObjectPath,
    /// 默认的那个钥匙串
    collection: OwnedObjectPath,
    /// 能不能弹窗
    can_ask: bool,
    /// 弹窗最多留多久
    patience: Duration,
}

impl Session {
    async fn open(bus: Builder<'_>, can_ask: bool, patience: Duration) -> Result<Self, Trouble> {
        let bus = bus
            .method_timeout(STEP)
            .build()
            .await
            .map_err(|_| Trouble::Missing("没有登录桌面（连不上会话的 D-Bus）".into()))?;
        let open = async {
            let service =
                Proxy::new_owned(bus.clone(), BUS, SERVICE, "org.freedesktop.Secret.Service")
                    .await?;
            let plain = ("plain", Variant::from(""));
            let (_, session): (OwnedVariant, OwnedObjectPath) =
                service.call("OpenSession", &plain).await?;
            let collection: OwnedObjectPath = service.call("ReadAlias", &("default",)).await?;
            zbus::Result::Ok((service, session, collection))
        };
        let (service, session, collection) = open.await.map_err(|e| failed("连接钥匙串", e))?;
        if is_none(&collection) {
            return Err(Trouble::Missing(
                "桌面的钥匙串还没有建好（没有默认的那个）".into(),
            ));
        }
        let s = Self {
            bus,
            service,
            session,
            collection,
            can_ask,
            patience,
        };
        // 有的实现锁着时搜不到东西，看起来像没有存过，所以先解锁
        let c = s.at(&s.collection, "Collection").await?;
        let is_locked: bool = c
            .get_property("Locked")
            .await
            .map_err(|e| failed("看钥匙串锁没锁", e))?;
        if is_locked {
            s.unlock(&s.collection).await?;
        }
        Ok(s)
    }

    async fn at(&self, path: &OwnedObjectPath, interface: &str) -> Result<Proxy<'static>, Trouble> {
        let interface = format!("org.freedesktop.Secret.{interface}");
        Proxy::new_owned(self.bus.clone(), BUS, path.clone(), interface)
            .await
            .map_err(|e| failed("连接钥匙串", e))
    }

    async fn unlock(&self, what: &OwnedObjectPath) -> Result<(), Trouble> {
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = self
            .service
            .call("Unlock", &(vec![what.clone()],))
            .await
            .map_err(|e| failed("解锁", e))?;
        self.ask(&prompt).await
    }

    /// 钥匙串要问用户时，等用户答完。没有桌面就不等。
    async fn ask(&self, prompt: &OwnedObjectPath) -> Result<(), Trouble> {
        if is_none(prompt) {
            return Ok(());
        }
        let p = self.at(prompt, "Prompt").await?;
        if !self.can_ask {
            let _: zbus::Result<()> = p.call("Dismiss", &()).await;
            return Err(Trouble::NoDesktop(
                "钥匙串锁着，这里又没有桌面，弹不出解锁的窗口".into(),
            ));
        }
        let what = |e| failed("请你解锁", e);
        // 先听着再弹，免得漏掉答复。钥匙串的程序中途没了，就不会有答复
        let done = p.receive_signal("Completed").await.map_err(what)?;
        let owners = p.receive_owner_changed().await.map_err(what)?;
        let timer = Timer::new(self.patience);
        let () = p.call("Prompt", &("",)).await.map_err(what)?;
        let (mut done, mut owners) = (pin!(done), pin!(owners));
        let mut watching = true;
        let answer = poll_fn(|cx| {
            if let Poll::Ready(m) = done.as_mut().poll_next(cx) {
                return Poll::Ready(m.ok_or("钥匙串的程序中途停了"));
            }
            if watching {
                match owners.as_mut().poll_next(cx) {
                    Poll::Ready(Some(_)) => return Poll::Ready(Err("钥匙串的程序中途停了")),
                    Poll::Ready(None) => watching = false,
                    Poll::Pending => {}
                }
            }
            match timer.is_up(cx.waker()) {
                true => Poll::Ready(Err("等了很久，没有等到你解锁")),
                false => Poll::Pending,
            }
        })
        .await;
        let answer = match answer {
            Ok(m) => m,
            Err(why) => {
                let _: zbus::Result<()> = p.call("Dismiss", &()).await;
                return Err(Trouble::Failed(why.into()));
            }
        };
        let body = answer.body().deserialize::<(bool, OwnedVariant)>();
        let dismissed = body.map_or(true, |(dismissed, _)| dismissed);
        if dismissed { Err(locked()) } else { Ok(()) }
    }

    /// 我们存的那一条；锁着的先解锁。
    async fn find(&self, name: &str) -> Result<Option<Proxy<'static>>, Trouble> {
        let (open, shut): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = self
            .service
            .call("SearchItems", &(attributes(name),))
            .await
            .map_err(|e| failed("在钥匙串里找", e))?;
        let item = match (open.into_iter().next(), shut.into_iter().next()) {
            (Some(i), _) => i,
            (None, Some(i)) => {
                self.unlock(&i).await?;
                i
            }
            (None, None) => return Ok(None),
        };
        self.at(&item, "Item").await.map(Some)
    }

    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, Trouble> {
        let Some(item) = self.find(name).await? else {
            return Ok(None);
        };
        let (secret,): (Secret,) = item
            .call("GetSecret", &(&self.session,))
            .await
            .map_err(|e| failed("从钥匙串里读", e))?;
        Ok(Some(secret.2))
    }

    async fn put(&self, name: &str, value: &[u8]) -> Result<(), Trouble> {
        let c = self.at(&self.collection, "Collection").await?;
        let properties = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                Variant::from("wishledger 的主密钥"),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Variant::from(attributes(name)),
            ),
        ]);
        let secret = (
            &self.session,
            Vec::<u8>::new(),
            value,
            "application/octet-stream",
        );
        let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = c
            .call("CreateItem", &(properties, secret, true))
            .await
            .map_err(|e| failed("存进钥匙串", e))?;
        self.ask(&prompt).await
    }

    async fn remove(&self, name: &str) -> Result<(), Trouble> {
        let Some(item) = self.find(name).await? else {
            return Ok(());
        };
        let prompt: OwnedObjectPath = item
            .call("Delete", &())
            .await
            .map_err(|e| failed("从钥匙串里删", e))?;
        self.ask(&prompt).await
    }
}

/// 对方用 `/` 表示没有。
fn is_none(p: &OwnedObjectPath) -> bool {
    p.as_str() == "/"
}

impl Keyring for SecretService {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, Trouble> {
        block_on(async {
            let s = Session::open(Builder::session(), has_desktop(), PROMPT).await?;
            s.get(name).await
        })
    }
    fn put(&self, name: &str, value: &[u8]) -> Result<(), Trouble> {
        block_on(async {
            let s = Session::open(Builder::session(), has_desktop(), PROMPT).await?;
            s.put(name, value).await
        })
    }
    fn remove(&self, name: &str) -> Result<(), Trouble> {
        block_on(async {
            let s = Session::open(Builder::session(), has_desktop(), PROMPT).await?;
            s.remove(name).await
        })
    }
}

/// 和假的服务直接连着说话，不经过真的 D-Bus，所以碰不到真的钥匙串。
#[cfg(test)]
mod tests {
    use std::{
        os::unix::net::UnixStream,
        sync::{Arc, Mutex},
    };

    use zbus::{Guid, fdo, interface, object_server::SignalEmitter};

    use super::*;

    #[derive(Default)]
    struct Fake {
        /// 有 D-Bus，没有钥匙串：只用命令行的服务器多半这样
        missing: bool,
        locked: bool,
        /// 用户怎么答复弹窗
        refuse: bool,
        /// 弹窗后不答复
        silent: bool,
        /// 弹窗后就断开
        crashes: bool,
        crash: Option<mpsc::Sender<()>>,
        prompts: usize,
        item: Option<(HashMap<String, String>, Vec<u8>)>,
    }

    type Shared = Arc<Mutex<Fake>>;

    fn path(p: &str) -> OwnedObjectPath {
        p.try_into().unwrap()
    }

    fn matches(s: &Shared, want: &HashMap<String, String>) -> bool {
        let s = s.lock().unwrap();
        s.item.as_ref().is_some_and(|(a, _)| a == want)
    }

    struct Service(Shared);
    #[interface(name = "org.freedesktop.Secret.Service")]
    impl Service {
        fn open_session(
            &self,
            kind: &str,
            _input: Variant<'_>,
        ) -> fdo::Result<(OwnedVariant, OwnedObjectPath)> {
            assert_eq!(kind, "plain");
            if self.0.lock().unwrap().missing {
                return Err(fdo::Error::ServiceUnknown("没有".into()));
            }
            let empty = OwnedVariant::try_from(Variant::from("")).unwrap();
            Ok((empty, path("/session/1")))
        }
        fn read_alias(&self, name: &str) -> OwnedObjectPath {
            assert_eq!(name, "default");
            path("/collection")
        }
        fn unlock(&self, _what: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
            (vec![], path("/prompt"))
        }
        fn search_items(
            &self,
            want: HashMap<String, String>,
        ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
            let found = if matches(&self.0, &want) {
                vec![path("/item")]
            } else {
                vec![]
            };
            (found, vec![])
        }
    }

    struct Collection(Shared);
    #[interface(name = "org.freedesktop.Secret.Collection")]
    impl Collection {
        #[zbus(property)]
        fn locked(&self) -> bool {
            self.0.lock().unwrap().locked
        }
        fn create_item(
            &self,
            properties: HashMap<String, OwnedVariant>,
            secret: Secret,
            replace: bool,
        ) -> (OwnedObjectPath, OwnedObjectPath) {
            assert!(replace && secret.0 == path("/session/1"));
            let a = &properties["org.freedesktop.Secret.Item.Attributes"];
            let a = HashMap::<String, String>::try_from(a.try_clone().unwrap()).unwrap();
            self.0.lock().unwrap().item = Some((a, secret.2));
            (path("/item"), path("/"))
        }
    }

    struct Item(Shared);
    #[interface(name = "org.freedesktop.Secret.Item")]
    impl Item {
        fn get_secret(&self, session: OwnedObjectPath) -> fdo::Result<(Secret,)> {
            let s = self.0.lock().unwrap();
            let (_, v) = s.item.as_ref().ok_or(fdo::Error::Failed("没有".into()))?;
            Ok(((session, vec![], v.clone(), "text/plain".into()),))
        }
        fn delete(&self) -> OwnedObjectPath {
            self.0.lock().unwrap().item = None;
            path("/")
        }
    }

    struct Prompt(Shared);
    #[interface(name = "org.freedesktop.Secret.Prompt")]
    impl Prompt {
        async fn prompt(
            &self,
            _window: &str,
            #[zbus(signal_emitter)] to: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            let refuse = {
                let mut s = self.0.lock().unwrap();
                s.prompts += 1;
                if let Some(c) = &s.crash {
                    let _ = c.send(());
                }
                if s.silent {
                    return Ok(());
                }
                s.locked = s.refuse;
                s.refuse
            };
            Self::completed(&to, refuse, Variant::from("")).await?;
            Ok(())
        }
        fn dismiss(&self) {}
        #[zbus(signal)]
        async fn completed(
            to: &SignalEmitter<'_>,
            dismissed: bool,
            result: Variant<'_>,
        ) -> zbus::Result<()>;
    }

    const PATIENCE: Duration = Duration::from_millis(300);

    /// 连上一个新开的假服务，做一件事。
    fn with<T>(s: &Shared, can_ask: bool, f: impl AsyncFnOnce(Session) -> T) -> Result<T, Trouble> {
        let (a, b) = UnixStream::pair().unwrap();
        let cut = a.try_clone().unwrap();
        let (shared, s) = (s.clone(), s.clone());
        let crash = shared.lock().unwrap().crashes;
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            block_on(async {
                let c = Builder::unix_stream(a)
                    .server(Guid::generate())
                    .p2p()
                    .serve_at(SERVICE, Service(s.clone()))
                    .serve_at("/collection", Collection(s.clone()))
                    .serve_at("/item", Item(s.clone()))
                    .serve_at("/prompt", Prompt(s))
                    .build()
                    .await
                    .unwrap();
                let mut all = pin!(zbus::MessageStream::from(&c));
                // 对方断开就结束
                while poll_fn(|cx| all.as_mut().poll_next(cx))
                    .await
                    .is_some_and(|m| m.is_ok())
                {}
                drop(stop);
            });
        });
        if crash {
            let (send, crashed) = mpsc::channel();
            shared.lock().unwrap().crash = Some(send);
            std::thread::spawn(move || {
                if crashed.recv().is_ok() {
                    let _ = cut.shutdown(std::net::Shutdown::Both);
                }
            });
        }
        let r = block_on(async {
            let s = Session::open(Builder::unix_stream(b).p2p(), can_ask, PATIENCE).await?;
            Ok(f(s).await)
        });
        let _ = stopped.recv_timeout(Duration::from_secs(5));
        r
    }

    #[test]
    fn speaks_the_secret_service_protocol() {
        let s = Shared::default();
        let get = |n: &'static str| with(&s, true, async move |x| x.get(n).await).unwrap();
        assert_eq!(get("a"), Ok(None));
        with(&s, true, async |x| x.put("a", &[1, 0, 255]).await)
            .unwrap()
            .unwrap();
        assert_eq!(get("a"), Ok(Some(vec![1, 0, 255])));
        assert_eq!(get("b"), Ok(None));
        with(&s, true, async |x| x.remove("a").await)
            .unwrap()
            .unwrap();
        assert_eq!(get("a"), Ok(None));
        assert_eq!(s.lock().unwrap().prompts, 0);
    }

    /// 认不出的话，没有桌面的服务器上什么密钥都存不了。
    #[test]
    fn a_bus_without_a_keyring_is_told_apart() {
        let s = Shared::default();
        s.lock().unwrap().missing = true;
        let r = with(&s, false, async |x| x.get("a").await);
        assert!(matches!(&r, Err(Trouble::Missing(_))), "{r:?}");
    }

    #[test]
    fn asks_to_unlock_once_and_respects_a_refusal() {
        let s = Shared::default();
        with(&s, true, async |x| x.put("a", b"k").await)
            .unwrap()
            .unwrap();
        let lock = |refuse| {
            let mut s = s.lock().unwrap();
            (s.locked, s.refuse) = (true, refuse);
        };
        let get = |can_ask| with(&s, can_ask, async |x| x.get("a").await);
        lock(true);
        assert_eq!(get(true), Err(locked()));
        assert_eq!(s.lock().unwrap().prompts, 1);
        // 没有桌面：不弹，也不等
        assert!(matches!(get(false), Err(Trouble::NoDesktop(m)) if m.contains("没有桌面")));
        assert_eq!(s.lock().unwrap().prompts, 1);
        lock(false);
        assert_eq!(get(true), Ok(Ok(Some(b"k".to_vec()))));
    }

    #[test]
    fn a_prompt_without_an_answer_ends() {
        for crashes in [false, true] {
            let s = Shared::default();
            {
                let mut s = s.lock().unwrap();
                (s.locked, s.silent, s.crashes) = (true, true, crashes);
            }
            let r = with(&s, true, async |x| x.get("a").await);
            assert!(matches!(&r, Err(Trouble::Failed(_))), "{r:?}");
            assert_eq!(s.lock().unwrap().prompts, 1);
        }
    }
}
