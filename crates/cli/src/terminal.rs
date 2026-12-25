//! 终端里的提问。答复直接从终端读，不经过标准库的缓冲：显示完问题之后先清空已经输入的，
//! 免得之前按下的键批准了还没看过的东西。

use std::{io::Write, time::Duration};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    termios::{QueueSelector, tcflush, tcgetwinsize},
};

/// 问题显示出来多久之内的输入不算：来不及看，多半是之前按的。
const SETTLE: Duration = Duration::from_millis(400);

/// 终端有多宽。
pub fn width() -> usize {
    match tcgetwinsize(std::io::stdout()) {
        Ok(w) if w.ws_col >= 40 => w.ws_col.into(),
        _ => 80,
    }
}

fn show(text: &str) {
    print!("{text}");
    let _ = std::io::stdout().flush();
}

/// 显示 `text` 和 `question`，读一行答复，去掉首尾空白；空行再问一次。
/// `gone` 为真（不必再问了）或输入结束时返回 None。
pub fn ask(text: &str, question: &str, gone: &dyn Fn() -> bool) -> Option<String> {
    if !text.is_empty() {
        println!("{text}");
    }
    show(question);
    std::thread::sleep(SETTLE);
    let stdin = std::io::stdin();
    let _ = tcflush(&stdin, QueueSelector::IFlush);
    let mut line = vec![];
    loop {
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 300_000_000,
        };
        match poll(&mut [PollFd::new(&stdin, PollFlags::IN)], Some(&wait)) {
            Ok(0) | Err(Errno::INTR) => {
                if gone() {
                    return None;
                }
                continue;
            }
            Ok(_) => {}
            Err(_) => return None,
        }
        let mut byte = [0];
        match rustix::io::read(&stdin, &mut byte) {
            Ok(1) if byte[0] != b'\n' => line.push(byte[0]),
            Ok(1) => {
                let answer = String::from_utf8_lossy(&line).trim().to_string();
                if !answer.is_empty() {
                    return Some(answer);
                }
                // 直接回车可能是误按，不当作答复
                line.clear();
                show(question);
            }
            Err(Errno::INTR | Errno::AGAIN) => {}
            _ => return None,
        }
    }
}

pub fn ask_yes(text: &str, question: &str) -> bool {
    let answer = ask(text, &format!("{question} [y/n] "), &|| false);
    matches!(answer.as_deref(), Some("y" | "Y" | "yes" | "是"))
}
