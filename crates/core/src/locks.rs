//! 应用的 actor 一次只处理一条消息。等待时检查死锁：互相等待的一圈里，
//! 最后来等的那个失败。

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Condvar, Mutex},
    time::Duration,
};

/// 等的时候多久看一次还要不要等。
const POLL: Duration = Duration::from_millis(100);

#[derive(Default)]
struct State {
    /// actor → 正在用它的运行链
    owner: HashMap<String, u64>,
    /// 运行链 → 正在等的 actor（一条链同时只等一个）
    waiting: HashMap<u64, String>,
    queue: HashMap<String, VecDeque<u64>>,
    /// 等着一起拿几个的，按先后
    together: VecDeque<(u64, BTreeSet<String>)>,
}

impl State {
    /// 轮到这条链用这个 actor 了。
    ///
    /// 有人等着一起拿它时，什么都没占的链让一让，否则一直忙的应用永远等不到空下来。
    /// 已经占着别的的不用让，还能越过正在让的：等着一起拿的人要等它们做完，让了就互相等。
    /// 所以不会死锁：等着一起拿的和让的都什么都不占，占着的只等别的占着的，
    /// 那种互相等的一圈在 `acquire_unless` 开头查。
    fn is_next(&self, actor: &str, chain: u64) -> bool {
        let wanted = self.together.iter().any(|(_, all)| all.contains(actor));
        let may = |c: &&u64| !wanted || self.owner.values().any(|o| o == *c);
        !self.owner.contains_key(actor) && self.queue[actor].iter().find(may) == Some(&chain)
    }

    /// 轮到这条链一起拿这些了。
    fn all_free(&self, actors: &BTreeSet<String>, chain: u64) -> bool {
        let mut before = self.together.iter().take_while(|(c, _)| *c != chain);
        before.all(|(_, all)| all.is_disjoint(actors))
            && !actors.iter().any(|a| self.owner.contains_key(a))
    }
}

#[derive(Default)]
pub struct ActorLocks {
    state: Mutex<State>,
    changed: Condvar,
}

pub struct Deadlock;

/// 为什么没有等到。
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Deadlock,
    /// 不再等了，和原因
    Stopped(String),
}

pub struct Guard<'a> {
    locks: &'a ActorLocks,
    actor: String,
}

impl ActorLocks {
    /// `chain`：一次由事件引起的运行，连同它请求引起的所有运行。
    pub fn acquire(&self, actor: &str, chain: u64) -> Result<Guard<'_>, Deadlock> {
        self.acquire_unless(actor, chain, &|| None)
            .map_err(|_| Deadlock)
    }

    /// 同上，`stop` 返回原因时不再等。它隔一会儿被调用一次，那时不占着这里的状态。
    pub fn acquire_unless(
        &self,
        actor: &str,
        chain: u64,
        stop: &dyn Fn() -> Option<String>,
    ) -> Result<Guard<'_>, Refused> {
        let mut s = self.state.lock().unwrap();
        let mut next = actor.to_string();
        let mut visited = HashSet::new();
        while let Some(&owner) = s.owner.get(&next) {
            if owner == chain {
                return Err(Refused::Deadlock);
            }
            if !visited.insert(owner) {
                break;
            }
            match s.waiting.get(&owner) {
                Some(a) => next = a.clone(),
                None => break,
            }
        }
        s.waiting.insert(chain, actor.to_string());
        s.queue.entry(actor.into()).or_default().push_back(chain);
        while !s.is_next(actor, chain) {
            s = self.changed.wait_timeout(s, POLL).unwrap().0;
            if s.is_next(actor, chain) {
                break;
            }
            drop(s);
            let why = stop();
            s = self.state.lock().unwrap();
            if let Some(why) = why {
                s.waiting.remove(&chain);
                s.queue.get_mut(actor).unwrap().retain(|c| *c != chain);
                // 排在后面的可能轮到了
                self.changed.notify_all();
                return Err(Refused::Stopped(why));
            }
        }
        s.waiting.remove(&chain);
        s.queue.get_mut(actor).unwrap().retain(|c| *c != chain);
        s.owner.insert(actor.into(), chain);
        Ok(Guard {
            locks: self,
            actor: actor.into(),
        })
    }

    /// 等到这些全都空着，一起拿。等的时候什么都不占；`stop` 同上。
    pub fn acquire_all(
        &self,
        actors: &BTreeSet<String>,
        chain: u64,
        stop: &dyn Fn() -> Option<String>,
    ) -> Result<Vec<Guard<'_>>, String> {
        let mut s = self.state.lock().unwrap();
        s.together.push_back((chain, actors.clone()));
        while !s.all_free(actors, chain) {
            s = self.changed.wait_timeout(s, POLL).unwrap().0;
            if s.all_free(actors, chain) {
                break;
            }
            drop(s);
            let why = stop();
            s = self.state.lock().unwrap();
            if let Some(why) = why {
                s.together.retain(|(c, _)| *c != chain);
                self.changed.notify_all();
                return Err(why);
            }
        }
        s.together.retain(|(c, _)| *c != chain);
        // 让着它的、排在它后面的，要的可能不是同样几个
        self.changed.notify_all();
        let guard = |a: &String| {
            s.owner.insert(a.clone(), chain);
            Guard {
                locks: self,
                actor: a.clone(),
            }
        };
        Ok(actors.iter().map(guard).collect())
    }

    /// 有几个在等它。
    #[cfg(test)]
    pub fn waiting(&self, actor: &str) -> usize {
        let s = self.state.lock().unwrap();
        s.queue.get(actor).map_or(0, |q| q.len())
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut s = self.locks.state.lock().unwrap();
        s.owner.remove(&self.actor);
        self.locks.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, thread, time::Duration};

    #[test]
    fn detects_cycles_across_chains() {
        let locks = Arc::new(ActorLocks::default());
        let a = locks.acquire("a", 1).ok().unwrap();
        let _b = locks.acquire("b", 2).ok().unwrap();
        assert!(locks.acquire("a", 1).is_err());
        let l = locks.clone();
        let t = thread::spawn(move || l.acquire("a", 2).is_ok());
        while locks.state.lock().unwrap().waiting.is_empty() {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(locks.acquire("b", 1).is_err());
        drop(a);
        assert!(t.join().unwrap());
    }

    #[test]
    fn gives_up_without_blocking_the_rest() {
        let locks = ActorLocks::default();
        let a = locks.acquire("a", 1).ok().unwrap();
        thread::scope(|t| {
            let gone = t.spawn(|| {
                let stop = || Some("停用了".to_string());
                locks.acquire_unless("a", 2, &stop).err()
            });
            while !locks.state.lock().unwrap().waiting.contains_key(&2) {
                thread::yield_now();
            }
            let next = t.spawn(|| locks.acquire("a", 3).is_ok());
            assert_eq!(
                gone.join().unwrap(),
                Some(Refused::Stopped("停用了".into()))
            );
            drop(a);
            assert!(next.join().unwrap());
        });
        // 不等的那个没有留下痕迹
        assert!(locks.acquire("a", 2).is_ok());
    }

    #[test]
    fn takes_all_or_waits_holding_none() {
        let locks = ActorLocks::default();
        let both = BTreeSet::from(["a".to_string(), "b".to_string()]);
        let b = locks.acquire("b", 1).ok().unwrap();
        thread::scope(|t| {
            let all = t.spawn(|| locks.acquire_all(&both, 2, &|| None).unwrap().len());
            thread::sleep(Duration::from_millis(20));
            // 拿着 b 的还能去拿 a
            assert!(locks.acquire("a", 1).is_ok());
            drop(b);
            assert_eq!(all.join().unwrap(), 2);
        });
        assert!(locks.acquire("a", 3).is_ok() && locks.acquire("b", 3).is_ok());
    }

    #[test]
    fn newcomers_let_the_one_taking_all_go_first() {
        let locks = ActorLocks::default();
        let both = BTreeSet::from(["a".to_string(), "b".to_string()]);
        let until = |f: &dyn Fn(&State) -> bool| {
            while !f(&locks.state.lock().unwrap()) {
                thread::yield_now();
            }
        };
        let b = locks.acquire("b", 1).ok().unwrap();
        thread::scope(|t| {
            let all = t.spawn(|| locks.acquire_all(&both, 2, &|| None).unwrap());
            until(&|s| !s.together.is_empty());
            // a 空着，新来的也等
            let new = t.spawn(|| locks.acquire("a", 3).ok().unwrap());
            until(&|s| s.waiting.contains_key(&3));
            thread::sleep(POLL * 2);
            assert!(!new.is_finished());
            // 占着 b 的越过它
            drop(locks.acquire("a", 1).ok().unwrap());
            drop(b);
            let all = all.join().unwrap();
            assert!(!new.is_finished());
            drop(all);
            drop(new.join().unwrap());
        });
        // 不等了：不再挡着别人
        let b = locks.acquire("b", 4).ok().unwrap();
        let stop = || Some("正在退出".to_string());
        assert!(locks.acquire_all(&both, 5, &stop).is_err());
        assert!(locks.acquire("a", 6).is_ok());
        drop(b);
    }
}
