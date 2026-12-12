//! Dyson Cyber backend: Glitch's testing harnesses, run manager,
//! investigation ledger service, PTY terminals, container peer guard,
//! operator classification, launcher isolation and loopback identity
//! forwarder.
//!
//! This crate has zero dependency on the `dyson` composition crate so the
//! testing engine, ledger wiring and trust boundaries can be built and
//! tested independently of the HTTP controller and web UI.

pub mod agent_tools;
pub mod csp;
pub mod identity;
pub mod launcher_env;
pub mod ledger;
pub mod ledger_hold;
pub mod operator;
pub mod peers;
pub mod runs;
pub mod terminal;
pub mod tools;
