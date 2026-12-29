//! wishledger 的核心：消息、账本、broker、审批者、内置 actor、沙箱。不依赖界面。
//! 入口是 `System::execute(Command)`。概念见 docs/glossary.md。

pub mod agent;
pub mod app_file;
pub mod approver;
pub mod asking;
pub mod autostart;
pub mod bounds;
pub mod broker;
pub mod builtin;
pub mod capability;
pub mod checker;
pub(crate) mod clock;
pub mod codegen;
pub mod command;
pub mod contents;
pub mod contract;
pub mod contract_file;
pub mod contract_value;
pub mod core;
pub mod core_dump;
pub mod examples;
pub mod explain;
pub mod failure;
pub mod helper;
pub mod keyring;
pub mod ledger;
pub mod llm;
pub mod locks;
pub mod manifest;
pub mod mcp;
pub mod model_call;
pub mod model_hints;
pub mod model_stream;
pub mod models;
mod net_error;
pub mod news;
pub mod os_sandbox;
mod partial;
pub mod process;
pub mod progress;
pub mod providers;
pub mod review;
pub mod runs;
pub mod sandbox;
pub mod scheduler;
pub mod secrets;
pub mod server;
pub mod switches;
pub mod system;
pub mod text;
pub mod timeline;
pub mod trial;
pub mod types;
mod typescript;
pub mod ui;
pub mod unanswered;
pub mod uninstall;
mod watching;
pub mod web;
pub mod wish;

#[cfg(test)]
mod tests;

pub use command::{Command, CommandError, Response};
pub use core::{Notification, SystemOptions};
pub use system::{OpenError, System};
