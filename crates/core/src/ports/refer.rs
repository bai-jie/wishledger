//! 权限和设置里怎么写“哪台设备的哪一条”：`设备公钥/编号#给人看的名字`。比的时候只看 `#` 前面的；
//! 名字是存的那一刻由系统写上的，那边以后改了名，同意过的仍然是同一条。

use crate::devices::DeviceKey;

/// 都可以：配对过的设备给这台的全部。
pub(crate) const ANY: &str = "*";

pub(crate) fn refer(device: &DeviceKey, id: &str, on: &str, name: &str) -> String {
    match name.is_empty() {
        true => format!("{device}/{id}"),
        false => format!("{device}/{id}#{on}：{name}"),
    }
}

fn bare(s: &str) -> &str {
    s.split_once('#').map_or(s, |(key, _)| key)
}

/// 是哪台设备的哪个编号；写得不对的为空。
pub(crate) fn read(s: &str) -> Option<(DeviceKey, &str)> {
    let (device, id) = bare(s).split_once('/')?;
    let right = (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric());
    let device = device.parse().ok()?;
    right.then_some((device, id))
}

/// 范围里的一项 `scope`，包不包括 `one`。
pub(crate) fn covers(scope: &str, one: &str) -> bool {
    match (scope == ANY, read(scope), read(one)) {
        (true, ..) => true,
        (_, Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 给人看的。
pub fn shown(s: &str) -> &str {
    match s.split_once('#') {
        _ if s == ANY => "你的设备给这台用的端口，都可以",
        Some((_, name)) => name,
        None => "一个不知道名字的端口",
    }
}

#[test]
fn only_the_same_port_of_the_same_device_is_covered() {
    let (a, b) = (DeviceKey([1; 32]), DeviceKey([2; 32]));
    let one = refer(&a, "abc1", "书房", "网页服务");
    assert_eq!(read(&one), Some((a, "abc1")));
    assert_eq!(shown(&one), "书房：网页服务");
    assert!(covers(ANY, &one) && covers(&one, &one));
    // 改了名还是同一条；名字一样的不是同一条
    assert!(covers(&one, &refer(&a, "abc1", "", "")));
    assert!(!covers(&one, &refer(&a, "abc2", "书房", "网页服务")));
    assert!(!covers(&one, &refer(&b, "abc1", "书房", "网页服务")));
    assert!(!covers(&one, ANY));
    let key = "0".repeat(64);
    for bad in [
        "",
        "*",
        "#",
        "abc/1",
        &key,
        &format!("{key}/"),
        &format!("{key}/a/b"),
    ] {
        assert!(read(bad).is_none(), "{bad}");
        assert!(!covers(bad, bad) || bad == ANY, "{bad}");
    }
}
