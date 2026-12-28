//! 把 HTTP 库的英文错误说成用户看得懂、知道该检查什么的话。

use std::io::{self, ErrorKind};

/// 读到一半超时：ureq 把自己的错误包在 `io::Error` 里，种类不一定是 `TimedOut`。
pub fn timed_out(e: &io::Error) -> bool {
    let own = e.get_ref().and_then(|x| x.downcast_ref::<ureq::Error>());
    e.kind() == ErrorKind::TimedOut || matches!(own, Some(ureq::Error::Timeout(_)))
}

pub fn explain(e: &ureq::Error) -> String {
    let known = match e {
        ureq::Error::HostNotFound => NOT_FOUND,
        ureq::Error::Io(e) => match e.kind() {
            ErrorKind::ConnectionRefused => "对方拒绝了连接，检查端口对不对、它有没有启动",
            ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => "网络不通",
            ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof => "连接中途断了",
            // 查不到域名没有单独的种类
            _ if e.to_string().contains("failed to lookup address") => NOT_FOUND,
            _ => "",
        },
        _ => "",
    };
    match known {
        "" => e.to_string(),
        k => k.into(),
    }
}

const NOT_FOUND: &str = "找不到这个网站，检查网址有没有写错、网络通不通";
