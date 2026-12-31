//! Landlock 的网络限制：只许往这几个端口开 TCP。seccomp 看不到要连到哪里，这里补上。
//! 内核 6.7 起才有；没有时照旧，由调用的人决定。要先设好 no_new_privs，只对这个线程和以后开的线程有效。

use super::seccomp::{Result, check};

/// 内核固定的接口，libc 里没有这几样。
const VERSION: u32 = 1;
const PORT_RULE: u32 = 2;
const BIND_TCP: u64 = 1;
const CONNECT_TCP: u64 = 2;

#[repr(C)]
struct Ruleset {
    files: u64,
    network: u64,
}

#[repr(C)]
struct Port {
    allowed: u64,
    port: u64,
}

/// 返回内核有没有这个本事。
pub(crate) fn only_connect_to(ports: &[u16]) -> Result<bool> {
    // SAFETY: 只问版本，没有指针
    let version =
        unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, VERSION) };
    if version < 4 {
        return Ok(false);
    }
    // SAFETY: 没有指针参数
    check("no_new_privs", unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into()
    })?;
    let rules = Ruleset {
        files: 0,
        network: BIND_TCP | CONNECT_TCP,
    };
    // SAFETY: 指针和长度都是上面这个变量的
    let set = check("landlock", unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &raw const rules,
            size_of::<Ruleset>(),
            0,
        )
    })?;
    for port in ports {
        let rule = Port {
            allowed: CONNECT_TCP,
            port: (*port).into(),
        };
        // SAFETY: 指针指向上面这个变量，内核只读它
        check("landlock 的规则", unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                set,
                PORT_RULE,
                &raw const rule,
                0,
            )
        })?;
    }
    // SAFETY: `set` 是刚得到的 fd，用完就关
    unsafe {
        let r = libc::syscall(libc::SYS_landlock_restrict_self, set, 0);
        let r = check("landlock 生效", r);
        libc::close(set as libc::c_int);
        r?;
    }
    Ok(true)
}
