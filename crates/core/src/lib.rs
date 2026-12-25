//! wishledger 的核心：消息、账本、broker、审批者、内置 actor、沙箱。不依赖界面。
//! 入口是 `System::execute(Command)`。概念见 docs/glossary.md。

pub mod bounds;
pub mod capability;
pub mod helper;
pub mod locks;
pub mod manifest;
pub mod os_sandbox;
pub mod sandbox;
pub mod text;
pub mod types;
mod typescript;
