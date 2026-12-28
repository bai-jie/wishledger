//! 应用的 actor 一次只处理一条消息。等待时检查死锁：互相等待的一圈里，
//! 最后来等的那个失败。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Condvar, Mutex},
};

#[derive(Default)]
struct State {
    /// actor → 正在用它的运行链
    owner: HashMap<String, u64>,
    /// 运行链 → 正在等的 actor（一条链同时只等一个）
    waiting: HashMap<u64, String>,
    queue: HashMap<String, VecDeque<u64>>,
}

#[derive(Default)]
pub struct ActorLocks {
    state: Mutex<State>,
    changed: Condvar,
}

pub struct Deadlock;

pub struct Guard<'a> {
    locks: &'a ActorLocks,
    actor: String,
}

impl ActorLocks {
    /// `chain`：一次由事件引起的运行，连同它请求引起的所有运行。
    pub fn acquire(&self, actor: &str, chain: u64) -> Result<Guard<'_>, Deadlock> {
        let mut s = self.state.lock().unwrap();
        let mut next = actor.to_string();
        let mut visited = HashSet::new();
        while let Some(&owner) = s.owner.get(&next) {
            if owner == chain {
                return Err(Deadlock);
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
        while s.owner.contains_key(actor) || s.queue[actor].front() != Some(&chain) {
            s = self.changed.wait(s).unwrap();
        }
        s.waiting.remove(&chain);
        s.queue.get_mut(actor).unwrap().pop_front();
        s.owner.insert(actor.into(), chain);
        Ok(Guard {
            locks: self,
            actor: actor.into(),
        })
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
}
