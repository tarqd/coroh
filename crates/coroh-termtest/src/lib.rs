//! coroh-termtest: end-to-end test harness (dev-only, unpublished).
//!
//! Runs programs (the `coroh` binary, the real `claude`) in a PTY and reads
//! the screen through a real terminal emulator, the way a user sees it:
//! - [`emu`]: the "user's terminal". `vt100` (a classic terminal) always;
//!   libghostty-vt (Ghostty's core, the modern-terminal target) with the
//!   `ghostty` feature. Tests loop over [`emu::all`].
//! - [`pty::Term`]: spawn, pump output into the emulator, answer its
//!   queries, wait for screen conditions, type, resize. On failure it panics
//!   with the screen drawn out and saves the raw output
//!   (`$COROH_E2E_ARTIFACTS`).
//! - [`mock::MockApi`] + [`claude::ClaudeHome`]: the real Claude Code against
//!   a scripted Messages API with a dummy key, in a throwaway home.
//! - [`norm`]: blanking what varies between runs (for comparing screens),
//!   and IP addresses and tickets in everything saved to disk.
//! - Children get a clean environment: what the test sets, plus
//!   [`pty::PASS_ENV`].
//! - [`vt`]: checks on the raw output (frames drawn outside synchronized
//!   output).
//!
//! Env knobs: `COROH_E2E_REQUIRE_GHOSTTY=1` / `COROH_E2E_REQUIRE_CLAUDE=1`
//! turn "backend/binary missing" from a skip into a failure (CI sets both);
//! `COROH_E2E_CLAUDE=<path>` picks the claude binary.

pub mod claude;
pub mod emu;
pub mod mock;
pub mod norm;
pub mod pty;
pub mod vt;

pub use emu::{Emulator, Modes, Screen};
pub use pty::Term;
