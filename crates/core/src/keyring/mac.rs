//! macOS 的 Keychain：放在用户的登录钥匙串里，一条“通用密码”。
//! 要不要弹窗问用户由系统决定：程序重新编译、没有签名时，可能每次都问。

use security_framework::{base::Error, passwords};

use super::{Keyring, Trouble};

const SERVICE: &str = "wishledger";

/// 系统的错误编号，见 `SecBase.h`。
const NOT_FOUND: i32 = -25300;
const CANCELLED: i32 = -128;
const AUTH_FAILED: i32 = -25293;
const NO_INTERACTION: i32 = -25308;
const NO_KEYCHAIN: i32 = -25307;

pub(super) struct Keychain;

fn trouble(e: Error) -> Trouble {
    match e.code() {
        CANCELLED | AUTH_FAILED => Trouble::Refused("你没有允许使用钥匙串".into()),
        NO_INTERACTION => Trouble::NoDesktop("钥匙串锁着，这里又没有桌面，弹不出解锁的窗口".into()),
        NO_KEYCHAIN => Trouble::Missing("没有登录钥匙串".into()),
        code => Trouble::Failed(format!("钥匙串出错（{code}）")),
    }
}

impl Keyring for Keychain {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>, Trouble> {
        match passwords::get_generic_password(SERVICE, name) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(trouble(e)),
        }
    }
    fn put(&self, name: &str, value: &[u8]) -> Result<(), Trouble> {
        passwords::set_generic_password(SERVICE, name, value).map_err(trouble)
    }
    fn remove(&self, name: &str) -> Result<(), Trouble> {
        match passwords::delete_generic_password(SERVICE, name) {
            Err(e) if e.code() != NOT_FOUND => Err(trouble(e)),
            _ => Ok(()),
        }
    }
}
