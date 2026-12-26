//! 把应用沙箱的引擎（src/sandbox/engine.wasm，来源见 crates/engine）编译成目标平台的机器码。
//! 程序里只带运行它的部分，不带编译器，运行时也就不用产生可执行内存。

use std::{env, fs, path::Path};

include!("src/sandbox/engine_config.rs");

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/sandbox/engine_config.rs");
    println!("cargo::rerun-if-changed=src/sandbox/engine.wasm");
    let mut config = engine_config();
    // 明确指定目标：不用只有构建机器才有的 CPU 指令
    config
        .target(&env::var("TARGET").unwrap())
        .expect("wasmtime 支持这个平台");
    let engine = wasmtime::Engine::new(&config).unwrap();
    let wasm = fs::read("src/sandbox/engine.wasm").unwrap();
    let code = engine.precompile_module(&wasm).unwrap();
    let out = Path::new(&env::var_os("OUT_DIR").unwrap()).join("engine.cwasm");
    fs::write(out, code).unwrap();
}
