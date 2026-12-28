//! SeeAgents backend: a local-first board for running AI coding agents, their
//! subagents and multi-account quotas.
//!
//! The crate is a library first so the desktop shell can embed the server:
//!
//! ```no_run
//! # async fn demo() -> Result<(), seeagents::ServerError> {
//! let server = seeagents::run(seeagents::ServerOptions::default()).await?;
//! println!("listening on {}", server.url()); // 4747, or a free port if that was taken
//! server.shutdown().await;
//! # Ok(())
//! # }
//! ```
//!
//! The `seeagents` binary (`src/main.rs`) is a thin wrapper over [`run`] and [`cli`].
//! Everything is read-only over the agents' own logs (`~/.claude`, `~/.codex`,
//! `~/.gemini`), and the HTTP API only listens on loopback (see [`security`]).

mod advisor;
mod advisor_text;
mod approvals;
mod attachments;
mod board;
mod chat_recovery;
mod checkpoint;
pub mod cli;
pub(crate) mod conversations;
pub mod delegate;
pub mod desktop;
mod direct;
mod focus;
mod git_ops;
mod gpt_accounts;
mod handoff;
pub mod i18n;
mod keep_awake;
mod library;
pub mod logging;
mod mcp;
mod models;
mod news;
mod notices;
mod notifier;
mod oauth;
mod pace;
mod phone_act;
mod phone_crypto;
mod phone_live;
mod platform;
mod ports;
mod previews;
mod profiles;
mod provider_login;
mod providers;
mod pull_requests;
pub mod remote;
pub mod responsiveness;
mod review;
pub mod schedules;
mod search_index;
pub mod security;
pub mod server;
mod sessions;
pub mod settings;
mod setup;
mod store;
mod temporary_chat;
mod terminal;
mod updater;
mod usage;
mod worktree;
mod worktree_manage;
mod worktree_setup;

pub use server::{DEFAULT_PORT, ServerError, ServerHandle, ServerOptions, run};
pub use settings::Settings;
