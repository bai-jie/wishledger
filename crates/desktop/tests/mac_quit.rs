//! 我们给窗口库的 app delegate 加了 `applicationShouldTerminate:`（见 `src/mac.rs` 的
//! `quit_properly`）。升级后它要是自己有了，就加不上，从 Dock 退出、注销时不会先收尾：在这里先发现。

#[cfg(target_os = "macos")]
fn main() {
    use objc2::{MainThreadMarker, runtime::AnyObject, sel};
    use objc2_app_kit::NSApplication;

    // 建好才有 delegate
    let _app = tauri::Builder::default()
        .build(tauri::generate_context!())
        .expect("建不了窗口库的程序");
    let mtm = MainThreadMarker::new().expect("要在主线程上");
    let delegate = NSApplication::sharedApplication(mtm).delegate();
    let delegate = delegate.expect("窗口库没有设 delegate");
    let object: &AnyObject = (*delegate).as_ref();
    let method = object
        .class()
        .instance_method(sel!(applicationShouldTerminate:));
    assert!(method.is_none(), "窗口库自己有了，要改 quit_properly");
    println!("ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
