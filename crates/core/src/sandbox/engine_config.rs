// wasmtime 的设置。编译（build.rs）和运行（engine.rs）都包含这个文件：两边不同就加载不了。

fn engine_config() -> wasmtime::Config {
    let mut c = wasmtime::Config::new();
    // 引擎是递归的。线程的栈要比它大（见 child.rs）
    c.max_wasm_stack(32 << 20);
    // 用不到，但要求不小于上面的
    c.async_stack_size(32 << 20);
    // 崩溃时只要知道原因，不要调用栈
    c.wasm_backtrace_max_frames(None);
    c.generate_address_map(false);
    c
}
