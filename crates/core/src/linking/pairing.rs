//! 配对走到了哪一步。两边说的话在 `link/pair.rs`，配对码在 `link/code.rs`。
//!
//! 同时只有一次，新开始的顶掉旧的。显示码的一台：
//! - 口令 5 分钟失效，试错 5 次作废，第一台交对的设备占住它，别的一律不行；
//! - 用户看过是谁、权限也选好了才记下（[`Core::accept_pairing`]），以前只在内存里；
//! - 等着的一条流断了，同一把设备私钥可以再连来，不用重新扫码。
//!
//! 扫码的一台照码上的公钥核对过对方，用户贴进来就是同意了，所以只等那边答复。

use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Linking, OFF_SAYS, State, not_ready};
use crate::{
    command::{CommandError, CommandErrorCode, CommandResult},
    contract_value::unbase64,
    core::Core,
    devices::{Device, DeviceKey, DeviceKind, DeviceRights, NewDevice},
    link::{
        code::{Code, Unreadable},
        network::Address,
        pair::{self, Card, Failed, Knock, LAST, No, Noted, Password, Said, read_head, write_head},
        secure::{Cut, Secure},
    },
    picture,
    qr::Qr,
    secrets::SecretValue,
};

/// 配对码多久失效；有人来了以后，等用户答复也这么久。
const CODE: Duration = Duration::from_secs(300);
/// 口令错几次就作废。
const WRONG: u8 = 5;
/// 扫码的一台一共最多等多久：码快失效时扫的，再加那边用户想的时间。
const JOIN: Duration = Duration::from_secs(620);
/// 找到过又断了，这么久还连不回去就算了。
const BACK: Duration = Duration::from_secs(60);
const CONNECT: Duration = Duration::from_secs(20);
/// 等用户答复时，多久看一眼那台还在不在。
const LOOK: Duration = Duration::from_millis(200);

/// 配对到哪一步了，给界面看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "is")]
pub enum PairingNow {
    /// 没有在配对。`why`：上一次为什么停了；配好了的、用户自己停的没有
    Idle { why: Option<String> },
    /// 正在打开网络
    Opening {},
    /// 显示着配对码，等另一台来扫
    Showing {
        code: String,
        qr: Qr,
        /// 还有多少秒失效
        seconds: u64,
    },
    /// 有一台扫了码，等用户答复
    Asking { guest: Guest, seconds: u64 },
    /// 扫了码，正在找那台
    Joining {},
    /// 找到了，等那边的用户同意
    Waiting {
        /// 它自己报的名字
        name: String,
        kind: DeviceKind,
        number: String,
    },
}

/// 扫了码、等用户同意的一台。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Guest {
    pub key: DeviceKey,
    /// 先填上的名字，用户可以改
    pub name: String,
    /// 它自己报的名字，不可信；去掉了看不见的字
    pub said: String,
    pub kind: DeviceKind,
    /// 核对数字，那台上显示的应当一样
    pub number: String,
    /// 还连着；否则断开了，可能会再来
    pub here: bool,
    /// 另外还有别的设备拿着同一个口令来过：配对码可能被别人看到了
    pub others: bool,
    /// 已经认得的，现在记的样子
    pub known: Option<Device>,
}

const BLURRED: &str =
    "照片里没有认出二维码。把屏幕调亮，让二维码占照片的一大半，正对着拍，等对上焦、没有反光再按";
const OTHER: &str = "照片里的二维码不是配对码。要拍另一台“我的设备 → 加一台”里显示的那个";

#[derive(Default)]
pub(super) struct Pairing {
    /// 第几次。停了的、顶掉的，编号就不对了
    id: u64,
    stage: Stage,
    ended: Option<Instant>,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    /// 上一次停了的原因：给界面看的，和给那台的
    Ended(Option<String>, No),
    Opening,
    Showing(Showing),
    Joining {
        /// 找到了的那台，和核对数字
        met: Option<(Card, String)>,
        cut: Option<Cut>,
    },
}

struct Showing {
    password: Password,
    until: Instant,
    wrong: u8,
    guest: Option<Here>,
    others: bool,
}

/// 占住了口令的那台。
struct Here {
    key: DeviceKey,
    who: Card,
    at: Address,
    number: String,
    /// 连着几条；断了的可能还没有发现，所以数着
    open: u32,
    /// 用户同意了
    agreed: Option<DeviceRights>,
}

impl Pairing {
    /// 要开着网络。
    pub fn is_on(&self) -> bool {
        !matches!(self.stage, Stage::Idle | Stage::Ended(..))
    }

    /// 正谈着，不能重新打开网络。用户同意了、那台也走了的不算：它那句“收到了”可能丢在路上，
    /// 这时还一直等到配对码过期；它真没有听到的话会再来，重新打开以后照样答它。
    pub fn is_busy(&self) -> bool {
        let gone = |g: &Here| g.agreed.is_some() && g.open == 0;
        match &self.stage {
            Stage::Showing(s) => !s.guest.as_ref().is_some_and(gone),
            _ => self.is_on(),
        }
    }

    /// 停下多久了。
    pub fn ended_for(&self) -> Option<Duration> {
        self.ended.map(|t| t.elapsed())
    }

    fn begin(&mut self, stage: Stage) -> u64 {
        self.end(None, No::Over);
        self.id += 1;
        self.stage = stage;
        self.id
    }

    /// 停下。正连着的断开。
    pub fn end(&mut self, why: Option<String>, no: No) {
        if let Stage::Joining { cut: Some(cut), .. } = &self.stage {
            cut.cut();
        }
        if self.is_on() {
            self.stage = Stage::Ended(why, no);
            self.ended = Some(Instant::now());
        }
    }

    /// 时间到了就停下，返回停了没有。
    pub fn expire(&mut self) -> bool {
        let Some(s) = self.showing().filter(|s| Instant::now() >= s.until) else {
            return false;
        };
        let why = match &s.guest {
            // 已经记下它了，只是没有等到它说收到
            Some(Here {
                agreed: Some(_), ..
            }) => None,
            Some(_) => Some("等了太久没有答复，这次配对停下了"),
            None => Some("配对码过期了"),
        };
        self.end(why.map(Into::into), No::Over);
        true
    }

    /// 时间马上就到。
    #[cfg(test)]
    pub fn hurry(&mut self) {
        if let Some(s) = self.showing() {
            s.until = Instant::now();
        }
    }

    fn showing(&mut self) -> Option<&mut Showing> {
        match &mut self.stage {
            Stage::Showing(s) => Some(s),
            _ => None,
        }
    }

    fn guest(&mut self, id: u64, key: &DeviceKey) -> Option<&mut Here> {
        let mine = self.id == id;
        let guest = self.showing().filter(|_| mine)?.guest.as_mut();
        guest.filter(|g| g.key == *key)
    }

    /// 还在等着谁来扫、来答复。
    pub fn open(&mut self) -> bool {
        self.expire();
        self.showing().is_some()
    }

    /// 正显示着配对码：来配对的那台凭什么经中转进来，到什么时候。
    pub fn relay_pass(&mut self) -> Option<(String, Instant)> {
        self.showing().map(|s| (s.password.relay_word(), s.until))
    }

    /// 有一台来出示口令。对的话占住它，返回是第几次配对。
    fn knock(&mut self, key: DeviceKey, k: Knock, number: String) -> Result<u64, No> {
        self.expire();
        let id = self.id;
        let s = self.showing().ok_or(No::Over)?;
        if s.password != k.password {
            // 已经有一台交对了，口令早就用掉了，再错也不碍它的事
            if s.guest.is_none() {
                s.wrong += 1;
                if s.wrong >= WRONG {
                    let why = "口令错了太多次，配对码作废了。请重新显示一个";
                    self.end(Some(why.into()), No::Wrong);
                }
            }
            return Err(No::Wrong);
        }
        match &mut s.guest {
            Some(g) if g.key == key => {
                (g.who, g.at, g.number) = (k.who, k.at, number);
                g.open += 1;
            }
            Some(_) => {
                s.others = true;
                return Err(No::Used);
            }
            None => {
                s.until = Instant::now() + CODE;
                s.guest = Some(Here {
                    key,
                    who: k.who,
                    at: k.at,
                    number,
                    open: 1,
                    agreed: None,
                });
            }
        }
        Ok(id)
    }

    /// 用户答复了没有。
    fn answer(&mut self, id: u64, key: &DeviceKey) -> Option<Result<DeviceRights, No>> {
        self.expire();
        match self.guest(id, key) {
            Some(g) => g.agreed.map(Ok),
            None => Some(Err(match &self.stage {
                Stage::Ended(_, no) if self.id == id => *no,
                _ => No::Declined,
            })),
        }
    }
}

fn stopped() -> CommandError {
    not_ready("这次配对停下了")
}

/// 正在进行的一次，出错、返回时停下它。
struct Going<'a> {
    linking: &'a Linking,
    id: u64,
}

impl Going<'_> {
    /// 还是这一次，就改一下。
    fn go<T>(&self, f: impl FnOnce(&mut Pairing) -> T) -> CommandResult<T> {
        let mut s = self.linking.state();
        match s.pairing.id == self.id && s.pairing.is_on() {
            true => Ok(f(&mut s.pairing)),
            false => Err(stopped()),
        }
    }
}

impl Drop for Going<'_> {
    fn drop(&mut self) {
        let _ = self.go(|p| p.end(None, No::Over));
        self.linking.changed.notify_all();
    }
}

impl Core {
    fn begin_pairing(&self, stage: Stage) -> CommandResult<Going<'_>> {
        if !self.links_switched_on()? {
            return Err(not_ready(OFF_SAYS));
        }
        let mut s = self.linking.state();
        if s.answers.is_none() {
            return Err(not_ready("wishledger 没有一直开着，别的设备连不过来"));
        }
        let id = s.pairing.begin(stage);
        drop(s);
        self.linking.changed.notify_all();
        let linking = &self.linking;
        Ok(Going { linking, id })
    }

    /// 显示一个配对码，等另一台来扫。
    pub(crate) fn start_pairing(&self) -> CommandResult<PairingNow> {
        let going = self.begin_pairing(Stage::Opening)?;
        let on = self.links_ready();
        let password = on.and_then(|on| {
            on.network.address().map_err(not_ready)?;
            Password::random().map_err(not_ready)
        });
        let password = password.inspect_err(|_| self.settle_links())?;
        let until = Instant::now() + CODE;
        going.go(|p| {
            p.stage = Stage::Showing(Showing {
                password,
                until,
                wrong: 0,
                guest: None,
                others: false,
            });
        })?;
        std::mem::forget(going);
        self.repass();
        self.pairing_now()
    }

    /// 停下，也就是不同意。已经同意的不受影响，让它说完。
    pub(crate) fn stop_pairing(&self) {
        {
            let p = &mut self.linking.state().pairing;
            let agreed = p.showing().and_then(|s| s.guest.as_ref()?.agreed);
            if agreed.is_none() {
                p.end(None, No::Declined);
            }
        }
        self.linking.changed.notify_all();
        self.settle_links();
    }

    pub(crate) fn pairing_now(&self) -> CommandResult<PairingNow> {
        // 换了网络，码里的地址也要跟着换，所以每次现写
        let on = self.linking.state().on.clone();
        let at = on.as_ref().and_then(|on| on.network.address().ok());
        let (guest, others, seconds) = {
            let p = &mut self.linking.state().pairing;
            p.expire();
            match &p.stage {
                Stage::Idle => return Ok(PairingNow::Idle { why: None }),
                Stage::Ended(why, _) => return Ok(PairingNow::Idle { why: why.clone() }),
                Stage::Opening => return Ok(PairingNow::Opening {}),
                Stage::Joining { met: None, .. } => return Ok(PairingNow::Joining {}),
                Stage::Joining {
                    met: Some((card, number)),
                    ..
                } => {
                    return Ok(PairingNow::Waiting {
                        name: self.said_name(card),
                        kind: card.kind,
                        number: number.clone(),
                    });
                }
                Stage::Showing(s) => {
                    let seconds = (s.until - Instant::now()).as_secs();
                    let Some(g) = &s.guest else {
                        let (Some(on), Some(at)) = (on, at) else {
                            return Ok(PairingNow::Opening {});
                        };
                        let code = Code {
                            device: on.me.key(),
                            at,
                            password: s.password,
                        };
                        let code = code.text();
                        let qr = Qr::new(&code).map_err(not_ready)?;
                        return Ok(PairingNow::Showing { code, qr, seconds });
                    };
                    if g.agreed.is_some() {
                        return Ok(PairingNow::Idle { why: None });
                    }
                    let guest = (g.key, g.who.clone(), g.number.clone(), g.open > 0);
                    (guest, s.others, seconds)
                }
            }
        };
        let (key, who, number, here) = guest;
        let known = self.device(&key)?;
        let name = match &known {
            Some(d) => d.name.clone(),
            None => self.suggest_device_name(&key, &who.name, who.kind)?,
        };
        let guest = Guest {
            key,
            name,
            said: self.said_name(&who),
            kind: who.kind,
            number,
            here,
            others,
            known,
        };
        Ok(PairingNow::Asking { guest, seconds })
    }

    /// 对方自己报的名字里能显示的部分。
    fn said_name(&self, card: &Card) -> String {
        match crate::devices::tidy_name(&card.name) {
            n if n.is_empty() => card.kind.title().into(),
            n => n,
        }
    }

    /// 用户看过、同意了。先记下，那台才会知道。
    pub(crate) fn accept_pairing(
        &self,
        device: DeviceKey,
        name: String,
        mine: bool,
        rights: DeviceRights,
    ) -> CommandResult<()> {
        let at = {
            // 拿着锁记：同时停下的，不会一边说不同意、一边又记下了
            let mut s = self.linking.state();
            s.pairing.expire();
            let id = s.pairing.id;
            let Some(g) = s.pairing.guest(id, &device) else {
                return Err(CommandError::new(
                    CommandErrorCode::Stale,
                    "要配对的那台设备已经不在等了，请重新显示一个配对码",
                ));
            };
            if g.agreed.is_some() {
                return Ok(());
            }
            self.add_device(NewDevice {
                key: device,
                name,
                said: g.who.name.clone(),
                kind: g.who.kind,
                mine,
                rights,
            })?;
            g.agreed = Some(rights);
            g.at.clone()
        };
        self.linking.changed.notify_all();
        self.note_link(&device, Some(&at), None)?;
        self.settle_links();
        Ok(())
    }

    /// 有一台连来配对，从头谈到完。
    pub(super) fn guest_comes(&self, mut s: Secure) {
        let key = s.peer;
        s.until(Some(Instant::now() + LAST));
        let (Ok(k), Ok(me)) = (read_head::<Knock>(&mut s.reading), self.own_card()) else {
            return;
        };
        let number = s.number();
        let met = self.linking.state().pairing.knock(key, k, number);
        self.linking.changed.notify_all();
        let id = match met {
            Ok(id) => id,
            Err(no) => return drop(write_head(&mut s.writing, &Said::No(no))),
        };
        let done = write_head(&mut s.writing, &Said::Wait(me)).is_ok()
            && match self.await_user(&s, id, &key) {
                Some(said) => {
                    s.until(Some(Instant::now() + LAST));
                    write_head(&mut s.writing, &said).is_ok()
                        && matches!(said, Said::Yes(_))
                        && read_head::<Noted>(&mut s.reading).is_ok()
                }
                None => false,
            };
        let p = &mut self.linking.state().pairing;
        if let Some(g) = p.guest(id, &key) {
            g.open -= 1;
            if done {
                p.end(None, No::Over);
            }
        }
        self.linking.changed.notify_all();
    }

    /// 等用户答复；它先断了就没有。
    fn await_user(&self, s: &Secure, id: u64, key: &DeviceKey) -> Option<Said> {
        let mut state = self.linking.state();
        loop {
            match state.pairing.answer(id, key) {
                Some(Ok(rights)) => return Some(Said::Yes(rights)),
                Some(Err(no)) => return Some(Said::No(no)),
                None if !s.quiet() => return None,
                None => state = self.linking.wait(state, LOOK),
            }
        }
    }

    /// 照片里的配对码。
    pub(crate) fn read_pairing_photo(&self, photo: &str) -> CommandResult<String> {
        let invalid = |m: String| CommandError::new(CommandErrorCode::Invalid, m);
        let raw = unbase64(photo).ok_or_else(|| invalid("这张照片坏了，解不开".into()))?;
        let helper = self.options.helper.as_ref();
        let found = picture::codes(helper, &raw, &|| None).map_err(|e| invalid(e.message))?;
        if found.is_empty() {
            return Err(invalid(BLURRED.into()));
        }
        // 屏幕上可能还有别的二维码
        let (mut wrong, mut says) = (0, Unreadable::NotACode);
        for text in found {
            match Code::read(&text) {
                Ok(_) => return Ok(text),
                Err(Unreadable::NotACode) => wrong += 1,
                Err(e) => says = e,
            }
        }
        Err(invalid(match says {
            Unreadable::NotACode if wrong > 0 => OTHER.into(),
            e => e.to_string(),
        }))
    }

    /// 扫了、贴了另一台的配对码。那边的用户答复了才返回。`mine`：是不是自己的设备。
    pub(crate) fn join_device(&self, code: &SecretValue, mine: bool) -> CommandResult<()> {
        let invalid = |m: String| CommandError::new(CommandErrorCode::Invalid, m);
        let code = Code::read(&code.0).map_err(|e| invalid(e.to_string()))?;
        let joining = Stage::Joining {
            met: None,
            cut: None,
        };
        let going = self.begin_pairing(joining)?;
        let r = (self.borrow_relay(&code)).and_then(|()| self.join(&going, &code, mine));
        drop(going);
        self.return_relay(mine && r.is_ok());
        self.settle_links();
        r
    }

    fn join(&self, going: &Going, code: &Code, mine: bool) -> CommandResult<()> {
        let on = self.links_ready()?;
        if on.me.key() == code.device {
            let m = "这是这一台自己的配对码。请拿到另一台设备上扫，或在这里贴另一台的";
            return Err(CommandError::new(CommandErrorCode::Invalid, m));
        }
        let knock = Knock {
            password: code.password,
            who: self.own_card()?,
            at: on.network.address().map_err(not_ready)?,
        };
        let (until, mut found) = (Instant::now() + JOIN, false);
        // 最后一次还连着是什么时候
        let mut last = Instant::now();
        loop {
            going.go(|_| ())?;
            let stream = on.network.connect(&code.at, CONNECT).map_err(Failed::Lost);
            let tried = stream.and_then(|s| pair::knock(s, &on.me, code.device, &knock));
            let answered = match tried {
                Ok((mut s, card)) => {
                    found = true;
                    let met = Some((card.clone(), s.number()));
                    let cut = Some(s.cut());
                    going.go(|p| p.stage = Stage::Joining { met, cut })?;
                    let r = pair::answer(&mut s, until);
                    last = Instant::now();
                    r.map(|gives| (s, card, gives))
                }
                Err(e) => Err(e),
            };
            match answered {
                Ok((mut s, card, gives)) => {
                    // 那边已经记下这一台了
                    self.note_joined(going, code, &card, mine, gives)?;
                    let _ = pair::noted(&mut s);
                    let _ = s.writing.finish();
                    return Ok(());
                }
                Err(Failed::Lost(why)) if !found => return Err(not_ready(unreachable(code, &why))),
                Err(Failed::Lost(_)) if Instant::now() < until && last.elapsed() < BACK => {
                    let (met, cut) = (None, None);
                    going.go(|p| p.stage = Stage::Joining { met, cut })?;
                    let s = self.linking.state();
                    drop(self.linking.wait(s, Duration::from_secs(1)));
                }
                Err(e) => {
                    going.go(|_| ())?;
                    return Err(not_ready(e.to_string()));
                }
            }
        }
    }

    fn note_joined(
        &self,
        going: &Going,
        code: &Code,
        card: &Card,
        mine: bool,
        gives: DeviceRights,
    ) -> CommandResult<()> {
        let key = code.device;
        let old = self.device(&key)?;
        let (name, rights) = match old {
            Some(d) => (d.name, d.rights),
            // 要不要让它操作这一台，在“我的设备”里另外给
            None => (
                self.suggest_device_name(&key, &card.name, card.kind)?,
                DeviceRights::None,
            ),
        };
        going.go(|_| {
            self.add_device(NewDevice {
                key,
                name,
                said: card.name.clone(),
                kind: card.kind,
                mine,
                rights,
            })
        })??;
        self.note_link(&key, Some(&code.at), Some(gives))?;
        Ok(())
    }
}

/// 一次也没有连上。
fn unreachable(code: &Code, why: &str) -> String {
    let mut ports: Vec<_> = code.at.ips.iter().map(|a| a.port()).collect();
    ports.sort_unstable();
    ports.dedup();
    let ports: Vec<_> = ports.iter().map(ToString::to_string).collect();
    let open = match ports.is_empty() {
        true => String::new(),
        false => format!("；那台有防火墙的话，要放行 UDP 端口 {}", ports.join("、")),
    };
    format!(
        "找不到那台设备（{why}）。两台要在同一个 Wi-Fi 或局域网里，或都和一台帮忙连接的设备配对过；那台要一直显示着配对码{open}"
    )
}

impl State {
    pub(super) fn pairs(&mut self) -> bool {
        self.pairing.open()
    }
}
