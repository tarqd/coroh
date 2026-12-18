//! Startup on terminals that answer queries promptly, late, or never.
//!
//! coroh asks the terminal whether it speaks the kitty keyboard protocol.
//! A terminal that never answers (a serial console, a multiplexer that
//! swallows queries) or answers late (a slow SSH link) must not hold up the
//! first frame, and answers that arrive after coroh stopped waiting must not
//! turn into keys for the agent or the chat box. Runs on every backend from
//! `emu::all()` plus the `emu::unresponsive()` ones.

mod common;

use std::time::{Duration, Instant};

use common::*;
use coroh_termtest::{Screen, Term};

/// From entering the alternate screen to the first frame. Drawing takes
/// milliseconds; the budget is for slow CI, and still well under the 2 s a
/// blocking keyboard probe waits on a terminal that never answers.
const FIRST_FRAME: Duration = Duration::from_millis(1000);

/// Pieces of query answers (DA1 `ESC[?1;2c` / `ESC[?62;…c`, kitty
/// `ESC[?0u`, cursor reports `ESC[r;cR`) as they'd show up if typed into
/// the agent (`cat` echoes ESC as `^[`) or the chat box.
fn junk(s: &Screen) -> Option<String> {
    s.rows.iter().find(|r| ["^[", "[?", "1;2c", "?0u", "62;"].iter().any(|n| r.contains(n)) || has_cpr(r)).cloned()
}

/// `<digits>;<digits>R`, a cursor position report without its ESC[.
fn has_cpr(row: &str) -> bool {
    let b = row.as_bytes();
    (0..b.len()).filter(|&i| b[i] == b'R').any(|i| {
        let col = b[..i].iter().rev().take_while(|c| c.is_ascii_digit()).count();
        col > 0 && i >= col + 2 && b[i - col - 1] == b';' && b[i - col - 2].is_ascii_digit()
    })
}

/// Pump `t` until it shows `what`, timing it from the alternate screen.
fn time_first_frame(t: &mut Term, what: &str) -> Duration {
    t.wait_until("alternate screen", T, |s| s.modes.alt_screen);
    let at = Instant::now();
    t.wait_text(what, T);
    at.elapsed()
}

#[test]
fn junk_spots_query_answers() {
    let screen = |row: &str| Screen { backend: "t", rows: vec![row.into()], cursor: (0, 0), modes: Default::default() };
    for row in ["❯ ^[[?1;2c", "^[[?0u", "x 12;40R", "❯ [?62;22c"] {
        assert!(junk(&screen(row)).is_some(), "{row}");
    }
    for row in ["❯ hello", "AGENT READY", "Ctrl-R 1;2 R"] {
        assert!(junk(&screen(row)).is_none(), "{row}");
    }
}

#[test]
fn startup_is_quick_and_clean_whether_or_not_the_terminal_answers() {
    let ghostty = coroh_termtest::emu::all().iter().any(|(n, _)| *n == "ghostty");
    let mut report = Vec::new();
    for (backend, make) in coroh_termtest::emu::all().into_iter().chain(coroh_termtest::emu::unresponsive()) {
        eprintln!("--- backend: {backend}");
        let host_p = Person::new("hana");
        let guest_p = Person::new("gus");
        let agent = fake_agent(host_p.dir.path());
        let ticket_file = host_p.dir.path().join("ticket");
        let mut host = Term::spawn(
            format!("startup-host-{backend}"),
            host_p.cmd(&[
                "host",
                "--agent",
                agent.to_str().unwrap(),
                "--join-code",
                "--no-relay",
                "--no-plugin",
                "--ticket-file",
                ticket_file.to_str().unwrap(),
            ]),
            (100, 30),
            make,
        )
        .unwrap();
        let host_ttff = time_first_frame(&mut host, "Send this to whoever should join");
        let (ticket, code) = read_ticket(&ticket_file, &mut host);
        let code = code.expect("join code line");

        let mut guest = Term::spawn(
            format!("startup-guest-{backend}"),
            guest_p.cmd(&["join", &ticket, &code, "--no-relay"]),
            (100, 30),
            make,
        )
        .unwrap();
        let guest_ttff = time_first_frame(&mut guest, "as gus");
        // Keys typed straight away, while the probe may still be waiting
        // for an answer, are held, not lost.
        let typed = Instant::now();
        guest.type_text("early");
        guest.wait_text("❯ early", T);
        let early = typed.elapsed();
        report.push(format!("{backend}: host {host_ttff:.0?}, guest {guest_ttff:.0?}, first keys shown after {early:.0?}"));
        eprintln!("{}", report.last().unwrap());

        // Let every answer land, however late, plus a moment to be read.
        let settle = Instant::now() + T;
        while host.replies_in_flight() || guest.replies_in_flight() {
            if Instant::now() > settle {
                host.fail("replies never delivered");
            }
            host.pump(Duration::from_millis(20));
            guest.pump(Duration::from_millis(20));
        }
        host.pump(Duration::from_millis(300));
        guest.pump(Duration::from_millis(300));

        // A stray ESC would have closed the host's invite card.
        if !host.screen().contains("Send this to whoever should join") {
            host.fail("invite card closed by itself (a query answer read as keys?)");
        }
        host_focus_agent(&mut host);
        host.type_text("probe-check\r");
        host.wait_text("probe-check", T);
        guest.wait_text("probe-check", T);
        guest.send(b"\x15"); // Ctrl-U: clear the line
        guest.type_text("hello");
        guest.wait_text("❯ hello", T);
        for t in [&mut host, &mut guest] {
            if let Some(row) = junk(&t.screen()) {
                t.fail(&format!("query answer on screen: {row:?}"));
            }
        }

        // Ghostty answers the keyboard probe (promptly, or 300 ms late):
        // coroh pushes the kitty flags either way.
        if backend == "ghostty" || (backend == "laggy" && ghostty) {
            for t in [&mut host, &mut guest] {
                if !t.screen().modes.kitty_keyboard {
                    t.fail("kitty keyboard flags not pushed on a terminal that supports them");
                }
            }
        }

        for (who, ttff) in [(&mut host, host_ttff), (&mut guest, guest_ttff)] {
            if ttff > FIRST_FRAME {
                who.fail(&format!("first frame took {ttff:?} after entering the alternate screen (budget {FIRST_FRAME:?})"));
            }
        }

        host.send(b"\x04");
        host.wait_exit(T);
        assert_restored(&mut host);
        guest.wait_exit(T);
        assert_restored(&mut guest);
    }
    eprintln!("time to first frame:\n  {}", report.join("\n  "));
}
