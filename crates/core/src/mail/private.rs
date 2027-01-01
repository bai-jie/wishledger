//! 认出验证码、重置密码、登录提醒、验证链接这类邮件：谁拿到它们，就可能进得了用户的别的账号。
//!
//! 按主题、发件人和正文里常见的说法认，**一定有认不出的**，也会认错几封正常的；所以它不是边界，
//! 只是默认少给一些，见 `docs/design/overview.md` 的“读邮件”。在沙箱的子进程里跑，只看文字，不联网。

use crate::text::same_name;

/// 主题里有一个就算。中文、日文、韩文的去掉空格再比。
const SUBJECTS: &[&str] = &[
    // 简体
    "验证码",
    "校验码",
    "动态码",
    "动态密码",
    "动态口令",
    "激活码",
    "安全码",
    "安全代码",
    "授权码",
    "一次性密码",
    "一次性代码",
    "一次性口令",
    "临时密码",
    "初始密码",
    "重置密码",
    "密码重置",
    "重设密码",
    "找回密码",
    "忘记密码",
    "修改密码",
    "密码修改",
    "更改密码",
    "设置密码",
    "设置您的密码",
    "设置你的密码",
    "密码已",
    "登录提醒",
    "登录通知",
    "登录验证",
    "登录确认",
    "登录链接",
    "登录异常",
    "登陆提醒",
    "登陆通知",
    "异地登录",
    "异地登陆",
    "异常登录",
    "异常登陆",
    "新设备登录",
    "新的登录",
    "可疑登录",
    "账号安全",
    "帐号安全",
    "账户安全",
    "帐户安全",
    "身份验证",
    "验证您的",
    "验证你的",
    "验证邮箱",
    "验证电子邮件",
    "验证邮件",
    "邮箱验证",
    "邮件验证",
    "邮箱确认",
    "确认您的邮箱",
    "确认你的邮箱",
    "确认您的电子邮件",
    "确认你的电子邮件",
    "激活您的",
    "激活你的",
    "激活账号",
    "激活帐号",
    "激活账户",
    "账号激活",
    "帐号激活",
    "账户激活",
    "两步验证",
    "二次验证",
    "双重认证",
    "绑定邮箱",
    "邮箱绑定",
    "更换邮箱",
    // 繁体
    "驗證碼",
    "動態密碼",
    "一次性密碼",
    "一次性代碼",
    "重設密碼",
    "重置密碼",
    "密碼重設",
    "忘記密碼",
    "變更密碼",
    "密碼已",
    "登入通知",
    "登入提醒",
    "登入驗證",
    "異常登入",
    "新裝置登入",
    "帳號安全",
    "帳戶安全",
    "驗證您的",
    "驗證你的",
    "驗證電子郵件",
    "啟用您的",
    "兩步驟驗證",
    "雙重驗證",
    // 日文、韩文
    "認証コード",
    "確認コード",
    "検証コード",
    "ワンタイム",
    "パスワードの再設定",
    "パスワード再設定",
    "パスワードのリセット",
    "パスワードリセット",
    "パスワードの変更",
    "パスワードが変更",
    "ログイン通知",
    "新しいログイン",
    "メールアドレスの確認",
    "인증번호",
    "인증코드",
    "비밀번호",
    "로그인알림",
    "새로운로그인",
];

/// 英文主题里的，空格算数。
const ENGLISH: &[&str] = &[
    "verification code",
    "verify code",
    "security code",
    "authentication code",
    "auth code",
    "access code",
    "recovery code",
    "login code",
    "log-in code",
    "log in code",
    "sign-in code",
    "sign in code",
    "signin code",
    "your code is",
    "one-time",
    "one time pass",
    "one time code",
    "passcode",
    "2fa",
    "two-factor",
    "two factor",
    "two-step",
    "2-step",
    "multi-factor",
    "reset your",
    "reset password",
    "password reset",
    "forgot your password",
    "forgotten password",
    "password change",
    "password was",
    "password has been",
    "change your password",
    "temporary password",
    "set your password",
    "set a password",
    "create your password",
    "new sign-in",
    "new sign in",
    "new signin",
    "new login",
    "new log-in",
    "new device",
    "sign-in attempt",
    "sign in attempt",
    "login attempt",
    "sign-in alert",
    "login alert",
    "login notification",
    "unusual sign",
    "unusual login",
    "unusual activity",
    "suspicious sign",
    "suspicious login",
    "suspicious activity",
    "security alert",
    "security notification",
    "verify your",
    "verify email",
    "email verification",
    "confirm your email",
    "confirm your e-mail",
    "confirm your account",
    "confirm your identity",
    "confirm email",
    "activate your",
    "account activation",
    "magic link",
    "login link",
    "log-in link",
    "sign-in link",
    "sign in to",
    "log in to",
];

/// 正文里后面（或前面）紧跟着一串数字就算。都去掉了空格。
const CODES: &[&str] = &[
    "验证码",
    "校验码",
    "动态码",
    "动态密码",
    "动态口令",
    "安全码",
    "安全代码",
    "登录码",
    "短信码",
    "一次性密码",
    "一次性代码",
    "临时密码",
    "驗證碼",
    "動態密碼",
    "一次性密碼",
    "一次性代碼",
    "認証コード",
    "確認コード",
    "検証コード",
    "ワンタイムパスワード",
    "인증번호",
    "인증코드",
    "verificationcode",
    "securitycode",
    "authenticationcode",
    "one-timecode",
    "onetimecode",
    "one-timepassword",
    "onetimepassword",
    "passcode",
    "logincode",
    "log-incode",
    "sign-incode",
    "signincode",
    "accesscode",
    "yourcodeis",
];

/// 短信里有一句就算：让人点链接去改密码、确认账号，或说“不是你本人登录的话”。
const PHRASES: &[&str] = &[
    "重置密码",
    "重设密码",
    "重置您的密码",
    "重置你的密码",
    "重置登录密码",
    "找回密码",
    "设置新密码",
    "验证您的邮箱",
    "验证你的邮箱",
    "验证您的电子邮件",
    "验证你的电子邮件",
    "验证您的身份",
    "验证你的身份",
    "确认您的邮箱",
    "确认你的邮箱",
    "激活您的账",
    "激活你的账",
    "激活您的帐",
    "激活你的帐",
    "激活账号",
    "激活帐号",
    "激活账户",
    "完成验证",
    "登录了您的",
    "登录了你的",
    "登录您的账",
    "登录你的账",
    "新设备登录",
    "异地登录",
    "异常登录",
    "重設密碼",
    "重置密碼",
    "驗證您的電子郵件",
    "驗證你的電子郵件",
    "パスワードを再設定",
    "パスワードをリセット",
    "メールアドレスを確認",
    "비밀번호재설정",
    "resetyourpassword",
    "resetthepassword",
    "resetmypassword",
    "chooseanewpassword",
    "createanewpassword",
    "verifyyouremail",
    "verifyyoure-mail",
    "verifyyouraccount",
    "verifyyouridentity",
    "verifythisemail",
    "confirmyouremail",
    "confirmyoure-mail",
    "confirmyouraccount",
    "confirmyouridentity",
    "activateyouraccount",
    "newsign-in",
    "newsignin",
    "newloginto",
    "signedintoyour",
    "loggedintoyour",
    "clicktosignin",
    "clicktologin",
];

/// 有这种话的，说的是一次性的数字：“码”“code”附近有数字就算。
const WARNINGS: &[&str] = &[
    "请勿泄露",
    "切勿泄露",
    "不要泄露",
    "请勿告诉",
    "不要告诉",
    "请勿转发",
    "非本人操作",
    "非您本人",
    "不是您本人",
    "不是你本人",
    "分钟内有效",
    "分钟内输入",
    "小时内有效",
    "請勿洩漏",
    "請勿洩露",
    "分鐘內有效",
    "donotshare",
    "don'tshare",
    "nevershare",
    "expiresin",
    "expirein",
    "validfor",
    "didnotrequest",
    "didn'trequest",
    "wasn'tyou",
    "wasnotyou",
];

/// 链接里有这些的。
const LINKS: &[&str] = &[
    "resetpassword",
    "reset-password",
    "reset_password",
    "passwordreset",
    "password-reset",
    "password_reset",
    "password/reset",
    "passwordrecovery",
    "verifyemail",
    "verify-email",
    "verify_email",
    "email/verify",
    "email-verification",
    "emailverification",
    "confirmemail",
    "confirm-email",
    "confirm_email",
    "email/confirm",
    "magiclink",
    "magic-link",
    "magic_link",
];

/// 只发这种信的地址。
const SENDERS: &[&str] = &[
    "accountprotection.microsoft.com",
    "accounts.google.com",
    "id.apple.com",
];

/// 比这短的才按 `PHRASES`、`LINKS` 认：长的多半是文章、资讯，只是提到。字数，不含空格。
const SHORT: usize = 1500;
/// 正文只看开头这么多字。
const LOOK: usize = 20_000;
/// 说法和数字最多隔几个字。
const NEAR: usize = 14;

fn squeezed(s: &str) -> String {
    // 全角的逗号会变成半角的，和数字里的分不开
    let s: String = (s.chars().take(LOOK))
        .map(|c| if c == '，' { '、' } else { c })
        .collect();
    same_name(&s)
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == '’' { '\'' } else { c })
        .collect()
}

fn any(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

/// 主题和发件人像不像。`address`：发件人的地址。
pub(super) fn by_subject(subject: &str, address: &str) -> bool {
    let plain = same_name(subject);
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let close = squeezed(subject);
    let address = address.to_lowercase();
    let (name, site) = address.rsplit_once('@').unwrap_or((&address, ""));
    let word = |s: &str, w: &str| s.split(|c: char| !c.is_alphanumeric()).any(|x| x == w);
    any(&close, SUBJECTS)
        || any(&plain, ENGLISH)
        || word(&plain, "otp")
        // “123456 is your Example code”
        || (word(&plain, "code") || close.contains("代码")) && !numbers(&plain).is_empty()
        || ["otp", "2fa", "verify", "verification"].iter().any(|w| word(name, w))
        || (SENDERS.iter()).any(|d| site == *d || site.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
}

/// 正文像不像。`links`：正文里的链接指到哪里。
pub(super) fn by_text(text: &str, links: &[String]) -> bool {
    let t = squeezed(text);
    if CODES.iter().any(|w| beside(&t, w, NEAR)) {
        return true;
    }
    if any(&t, WARNINGS)
        && ["码", "碼", "code", "pin"]
            .iter()
            .any(|w| beside(&t, w, NEAR * 2))
    {
        return true;
    }
    t.chars().take(SHORT + 1).count() <= SHORT
        && (any(&t, PHRASES) || links.iter().any(|l| any(&l.to_lowercase(), LINKS)))
}

/// 像验证码的数字：4 到 8 位，不是金额、日期、时间、电话里的一段。给出每个从哪里到哪里。
fn numbers(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if !digit(i) {
            i += 1;
            continue;
        }
        let from = i;
        while digit(i) {
            i += 1;
        }
        let before = from.checked_sub(1);
        let joined = match before.map(|p| b[p]) {
            Some(b'.' | b',' | b'/' | b':' | b'-') => from > 1 && digit(from - 2),
            Some(b'$' | b'*' | b'+' | b'#') => true,
            _ => s[..from].ends_with(['¥', '€', '£', '₩']),
        };
        let goes_on = match b.get(i) {
            // 千分位后面正好三位；别的逗号后面是下一句
            Some(b',') => (1..4).all(|n| digit(i + n)) && !digit(i + 4),
            Some(b'.' | b'/' | b':' | b'-') => digit(i + 1),
            Some(b'%' | b'*') => true,
            _ => ["元", "年", "円", "원"]
                .iter()
                .any(|u| s[i..].starts_with(u)),
        };
        let year = i - from == 4 && ("1900".."2100").contains(&&s[from..i]);
        if (4..=8).contains(&(i - from)) && !joined && !goes_on && !year {
            out.push((from, i));
        }
    }
    out
}

/// `word` 前后 `near` 个字以内、同一句里，有没有像验证码的数字。
fn beside(s: &str, word: &str, near: usize) -> bool {
    const ENDS: &[char] = &['。', '；', ';', '！', '!', '？', '?'];
    let close = |between: &str| between.chars().count() <= near && !between.contains(ENDS);
    let all = numbers(s);
    s.match_indices(word).take(200).any(|(at, w)| {
        let end = at + w.len();
        all.iter().any(|(from, to)| {
            (*from >= end && close(&s[end..*from])) || (*to <= at && close(&s[*to..at]))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_that_give_access() {
        for s in [
            "【某站】您的验证码是 839201",
            "验 证 码",
            "请重置密码",
            "您的账号在新设备登录",
            "你的 Example 账号异地登录提醒",
            "请验证你的邮箱地址",
            "驗證您的電子郵件地址",
            "パスワードの再設定について",
            "[Example] 인증번호 안내",
            "G-482913 is your Google verification code",
            "482913 is your Example code",
            "Reset your Example password",
            "New sign-in to your account",
            "Security alert",
            "Your one-time passcode",
            "OTP for your transaction",
            "Ｖｅｒｉｆｙ your email",
        ] {
            assert!(by_subject(s, "a@example.com"), "{s}");
        }
        for (s, from) in [
            ("你好", "no-reply@accounts.google.com"),
            (
                "你好",
                "account-security-noreply@accountprotection.microsoft.com",
            ),
            ("Hello", "otp@bank.example.com"),
            ("Hello", "no-reply@mail.id.apple.com"),
        ] {
            assert!(by_subject(s, from), "{from}");
        }
    }

    #[test]
    fn ordinary_subjects_are_left_alone() {
        for s in [
            "今天的语文作业",
            "关于校园安全通知",
            "暑假防溺水安全提醒",
            "您收到一张电子发票【发票金额：128.00元】",
            "12 月信用卡电子账单",
            "Your order 20261229 has shipped",
            "Code review: fix the parser",
            "周报 2026 年第 52 周",
            "机票预订确认：CA1234",
            "Meeting notes 2026",
            "",
        ] {
            assert!(!by_subject(s, "teacher@example.com"), "{s}");
        }
        // 相似的域名不算
        assert!(!by_subject("你好", "a@notaccounts.google.com.example.com"));
    }

    #[test]
    fn texts_with_a_code_or_a_link_to_change_the_password() {
        for t in [
            "您的验证码是：839201，5 分钟内有效。",
            "您好！\n\n您正在登录某网站，验证码为\n\n  839 201 \n\n请勿告诉他人。",
            "839201 是您的登录验证码",
            "Your verification code is:\n\n482913\n\nIt expires in 10 minutes.",
            "Enter this code to continue: 482 913. If you didn’t request this, ignore this email.",
            "点击下面的按钮重置密码：",
            "请点击以下链接，验证您的邮箱。",
            "We noticed a new sign-in to your account from Chrome on Windows.",
        ] {
            assert!(by_text(t, &[]), "{t}");
        }
        let link = "https://example.com/account/reset-password?token=abc".to_string();
        assert!(by_text("请在一小时内打开这个链接。", &[link]));
    }

    #[test]
    fn ordinary_texts_are_left_alone() {
        let long =
            "这一期介绍怎样挑一个好密码。很多网站可以重置密码，也可以打开两步验证。".repeat(60);
        for t in [
            "请各位家长提醒孩子完成第 12 页的练习，明天交。",
            "您尾号 1234 的信用卡本期应还 5678.90 元。请勿向任何人透露验证码。客服电话 95588。",
            "发票代码 044002100111，发票号码 12345678，金额 128.00 元。",
            "会议号 482-913-555，时间 2026/12/30 10:00。",
            "Order code review meeting at 10:00 in room 1204",
            long.as_str(),
        ] {
            assert!(!by_text(t, &[]), "{t}");
        }
    }

    #[test]
    fn numbers_that_look_like_codes() {
        let of = |s: &str| {
            (numbers(s).iter())
                .map(|(a, b)| s[*a..*b].to_string())
                .collect::<Vec<_>>()
        };
        for (s, code) in [
            ("839201", "839201"),
            ("a1234b", "1234"),
            ("是:4821。", "4821"),
            ("839201,5分钟", "839201"),
            ("839201,请", "839201"),
        ] {
            assert_eq!(of(s), [code], "{s}");
        }
        for s in [
            "2026年",
            "1234元",
            "12.3456",
            "1,2345",
            "1234,567",
            "10:3000",
            "2026/1230",
            "123456789",
            "123",
            "¥9900",
            "$9900",
            "9900.00",
            "6222****1234",
            "+8613800",
            "1900",
            "95%",
            "9500%",
        ] {
            assert_eq!(of(s), [""; 0], "{s}");
        }
    }
}
