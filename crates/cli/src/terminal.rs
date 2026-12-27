//! 终端里的提问。答复直接从终端读，不经过标准库的缓冲：显示完问题之后先清空已经输入的，
//! 免得之前按下的键批准了还没看过的东西。
//!
//! 提问期间别的输出（如 agent 说的话）先攒着，不能插在问题和答复之间。

use std::{io::Write, sync::Mutex, time::Duration};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    termios::{QueueSelector, tcflush, tcgetwinsize},
};

/// 问题显示出来多久之内的输入不算：来不及看，多半是之前按的。
const SETTLE: Duration = Duration::from_millis(400);

/// 正在提问时攒下的输出。
static HELD: Mutex<Option<String>> = Mutex::new(None);

/// 输出一段不是我们说的话（每行已有前缀）；正在提问时等问完再显示。
pub fn say(text: &str) {
    let text = &crate::show::fold(text, width());
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *held {
        None => println!("{text}"),
        Some(h) if h.len() < 1 << 20 => {
            h.push_str(text);
            h.push('\n');
        }
        // 太多了：账本里有
        Some(_) => {}
    }
}

struct Hold;

impl Hold {
    fn new() -> Self {
        *HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some(String::new());
        Self
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = held.take() {
            print!("{h}");
            let _ = std::io::stdout().flush();
        }
    }
}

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
    let _hold = Hold::new();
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

/// 读一行不显示出来的内容，如密钥。不在终端里时从标准输入读。
pub fn ask_hidden(question: &str) -> Result<String, String> {
    use rustix::termios::{LocalModes, OptionalActions, isatty, tcgetattr, tcsetattr};
    let stdin = std::io::stdin();
    let failed = |e: Errno| format!("读不了终端：{e}");
    let mut line = String::new();
    if !isatty(&stdin) {
        stdin.read_line(&mut line).map_err(|e| e.to_string())?;
        return Ok(line.trim().to_string());
    }
    let before = tcgetattr(&stdin).map_err(failed)?;
    let mut quiet = before.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    eprint!("{question}");
    tcsetattr(&stdin, OptionalActions::Flush, &quiet).map_err(failed)?;
    let r = stdin.read_line(&mut line);
    // 不管读成没有，都要恢复显示
    let restored = tcsetattr(&stdin, OptionalActions::Now, &before);
    eprintln!();
    r.map_err(|e| e.to_string())?;
    restored.map_err(failed)?;
    Ok(line.trim().to_string())
}

pub fn ask_yes(text: &str, question: &str) -> bool {
    let answer = ask(text, &format!("{question} [y/n] "), &|| false);
    matches!(answer.as_deref(), Some("y" | "Y" | "yes" | "是"))
}
