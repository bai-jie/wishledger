//! agent 进程唯一的网络出口：只转发到允许的几个地址的 CONNECT 代理。

use std::{
    io::{self, Read, Write},
    net::TcpStream,
    os::unix::net::{UnixListener, UnixStream},
    time::Duration,
};

use wishledger_core::text::escape as esc;

pub struct Proxy {
    /// `主机:端口`
    pub allowed: Vec<String>,
    /// 上一级 HTTP 代理（用户自己的 HTTPS_PROXY），`主机:端口`
    pub upstream: Option<String>,
}

/// 一次读一个字节直到空行，不会多读走后面的内容。
fn head(from: &mut impl Read) -> io::Result<String> {
    let mut out = vec![];
    let mut b = [0];
    while !out.ends_with(b"\r\n\r\n") {
        if out.len() > 8192 || from.read(&mut b)? == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        out.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

impl Proxy {
    pub fn serve(self, listener: UnixListener) {
        let this = std::sync::Arc::new(self);
        for c in listener.incoming().flatten() {
            let this = this.clone();
            std::thread::spawn(move || {
                let _ = this.handle(c);
            });
        }
    }

    fn handle(&self, mut c: UnixStream) -> io::Result<()> {
        c.set_read_timeout(Some(Duration::from_secs(30)))?;
        let request = head(&mut c)?;
        let mut words = request.split_whitespace();
        let target = match (words.next(), words.next()) {
            (Some("CONNECT"), Some(t)) => t.to_ascii_lowercase(),
            _ => return c.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n"),
        };
        if !self.allowed.contains(&target) {
            return c.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n");
        }
        let up = match self.connect(&target) {
            Ok(u) => u,
            Err(e) => {
                let e = e.to_string();
                eprintln!("agent 连不上 {}：{}", esc(&target), esc(&e));
                return c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n");
            }
        };
        c.set_read_timeout(None)?;
        c.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
        let (mut c2, mut up2) = (c.try_clone()?, up.try_clone()?);
        let mut up = up;
        let t = std::thread::spawn(move || {
            let _ = io::copy(&mut c2, &mut up);
            let _ = up.shutdown(std::net::Shutdown::Write);
        });
        let _ = io::copy(&mut up2, &mut c);
        let _ = c.shutdown(std::net::Shutdown::Both);
        let _ = t.join();
        Ok(())
    }

    fn connect(&self, target: &str) -> io::Result<TcpStream> {
        let Some(p) = &self.upstream else {
            return TcpStream::connect(target);
        };
        let mut s = TcpStream::connect(p.as_str())?;
        s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())?;
        let answer = head(&mut s)?;
        if answer.split_whitespace().nth(1) != Some("200") {
            let line = answer.lines().next().unwrap_or_default();
            return Err(io::Error::other(format!("上一级代理拒绝：{line}")));
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allowed_targets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let good = server.local_addr().unwrap().to_string();
        let l = UnixListener::bind(&path).unwrap();
        let p = Proxy {
            allowed: vec![good.clone()],
            upstream: None,
        };
        std::thread::spawn(move || p.serve(l));
        std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            s.write_all(b"hi").unwrap();
        });
        let ask = |line: &str| {
            let mut c = UnixStream::connect(&path).unwrap();
            c.write_all(format!("{line}\r\n\r\n").as_bytes()).unwrap();
            let mut out = String::new();
            let _ = c.read_to_string(&mut out);
            out
        };
        assert!(ask("CONNECT example.com:443 HTTP/1.1").contains("403"));
        assert!(ask("CONNECT 127.0.0.1:1 HTTP/1.1").contains("403"));
        assert!(ask("GET http://example.com/ HTTP/1.1").contains("405"));
        assert!(ask(&format!("CONNECT {good} HTTP/1.1")).ends_with("\r\n\r\nhi"));
    }
}
