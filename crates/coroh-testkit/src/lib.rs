//! coroh-testkit: test kit for running the real Claude Code (dev-only,
//! unpublished).
//!
//! - [`mock::MockApi`]: a scripted stand-in for the Anthropic Messages API,
//!   so `claude` runs with a dummy key (`ANTHROPIC_BASE_URL` points here).
//!   Nothing bills. It records every request's raw body for marker scans,
//!   and a [`mock::Gate`] lets a script hold a reply open.
//! - [`claude::ClaudeHome`]: a throwaway home and config for that `claude`,
//!   with the first-run dialogs answered. [`ClaudeHome::command`] builds a
//!   `std::process::Command` for headless runs; [`ClaudeHome::apply`] does
//!   the same for a PTY run.
//! - [`pty::Term`] with [`emu::Vt100`]: run a program in a PTY and read its
//!   screen; wait for text, type, click (an SGR mouse report), resize. On failure it panics with the
//!   screen drawn out and saves the raw output (`$COROH_E2E_ARTIFACTS`, else
//!   the temp dir), with addresses and tickets blanked ([`norm`]).
//! - [`dialog`]: answer the engine's own dialog as a person does.
//! - [`vt`]: checks on raw output (frames drawn outside synchronized output).
//! - [`uds`]: a blocking HTTP/1.1 client over a Unix socket (the coroh
//!   daemon's API), with a line reader for chunked streams.
//! - Children get a clean environment: what the test sets, plus
//!   [`pty::PASS_ENV`].
//!
//! Env knobs: `COROH_E2E_REQUIRE_CLAUDE=1` turns "no `claude` found" from a
//! skip into a failure (CI sets it); `COROH_E2E_CLAUDE=<path>` picks the
//! claude binary.
//!
//! [`ClaudeHome::command`]: claude::ClaudeHome::command
//! [`ClaudeHome::apply`]: claude::ClaudeHome::apply

pub mod claude;
pub mod dialog;
pub mod emu;
pub mod mock;
pub mod norm;
pub mod pty;
pub mod uds;
pub mod vt;

pub use emu::{Emulator, Modes, Screen};
pub use pty::Term;
