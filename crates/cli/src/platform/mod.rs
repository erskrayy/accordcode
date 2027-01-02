//! Platform interfaces: local HTTP API, ACP adapter, remote client and updater.
//!
//! These modules reuse the existing agent loop, session log, tools and
//! connection store; they do not implement a second agent core.

pub mod acp;
mod execution;
pub mod extensions;
mod harness;
mod mcp;
mod permissions;
pub mod remote;
pub mod runner;
pub mod server;
pub mod update;
pub mod web;
pub mod workspace;
