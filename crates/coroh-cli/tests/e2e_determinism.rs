//! Claude Code's screen is deterministic under the harness: the same flow
//! twice gives the same screens, once blanked (`Screen::normalized`). If a
//! new Claude Code version adds something that varies (a tip, a clock, a
//! random word), this fails with the rows that differ, before it makes the
//! other tests or cross-version recordings flaky.

mod common;

use std::time::Duration;

use common::*;
use coroh_termtest::claude::{self, ClaudeHome};
use coroh_termtest::emu::Make;
use coroh_termtest::mock::{MockApi, Reply};
use coroh_termtest::{Screen, Term};

/// After this long without a change, a screen counts as settled.
const QUIET: Duration = Duration::from_millis(1500);

fn script(r: &coroh_termtest::mock::Request) -> Reply {
    Reply::Text(if r.last_user_text().contains("hello from host") { "REPLY-FOR-HOST-OK".into() } else { "ok".into() })
}

/// Host prompt → reply, a guest joins and chats; the settled, blanked host
/// and guest screens.
fn run(bin: &std::path::Path, backend: &str, make: Make, i: usize) -> (Screen, Screen) {
    let mock = MockApi::start(script);
    let home = ClaudeHome::new(mock.url());
    let host_p = Person::new("hana");
    let guest_p = Person::new("gus");
    let tf = host_p.dir.path().join("ticket");
    let mut cmd = host_p.cmd(&[
        "host",
        "--agent",
        bin.to_str().unwrap(),
        "--join-code",
        "--no-relay",
        "--ticket-file",
        tf.to_str().unwrap(),
        "--",
        "--permission-mode",
        "default",
    ]);
    home.apply(&mut cmd);
    let mut host = Term::spawn(format!("det-host-{backend}-{i}"), cmd, (110, 34), make).unwrap();
    host.wait_text("? for shortcuts", T);
    host_focus_agent(&mut host);
    host.type_text("hello from host");
    host.wait_text("hello from host", T);
    host.send(b"\r");
    host.wait_text("REPLY-FOR-HOST-OK", T);

    let (ticket, code) = read_ticket(&tf, &mut host);
    let mut guest =
        Term::spawn(format!("det-guest-{backend}-{i}"), guest_p.cmd(&["join", &ticket, &code.unwrap(), "--no-relay"]), (96, 30), make)
            .unwrap();
    guest.wait_text("REPLY-FOR-HOST-OK", T);
    guest.type_text("room hello from gus\r");
    host.wait_text("room hello from gus", T);
    guest.wait_text("room hello from gus", T);

    let h = host.settle(QUIET, T).normalized();
    let g = guest.settle(QUIET, T).normalized();
    // Settled means settled: nothing moved on either side meanwhile.
    let h2 = host.settle(QUIET, T).normalized();
    assert_eq!(h, h2, "[{backend}] host screen changed after settling");

    host.send(b"\x1d");
    host.wait_text("coroh ^]", T);
    host.send(b"\x03");
    host.pump(Duration::from_millis(100));
    host.send(b"\x03");
    host.wait_exit(T);
    guest.wait_exit(T);
    (h, g)
}

/// The rows that differ, for the failure message.
fn diff(a: &Screen, b: &Screen) -> String {
    let mut out = String::new();
    for i in 0..a.rows.len().max(b.rows.len()) {
        let (x, y) = (a.rows.get(i).map_or("", String::as_str), b.rows.get(i).map_or("", String::as_str));
        if x != y {
            out += &format!("{i:>3} run 1: {x}\n    run 2: {y}\n");
        }
    }
    if a.cursor != b.cursor {
        out += &format!("cursor {:?} vs {:?}\n", a.cursor, b.cursor);
    }
    out
}

#[test]
fn claude_screens_repeat_exactly() {
    let Some(bin) = claude::require() else { return };
    each_backend(|backend, make| {
        let (h1, g1) = run(&bin, backend, make, 1);
        let (h2, g2) = run(&bin, backend, make, 2);
        for (who, a, b) in [("host", &h1, &h2), ("guest", &g1, &g2)] {
            let d = diff(a, b);
            assert!(d.is_empty(), "[{backend}] {who} screens differ between runs:\n{d}\nrun 1:\n{a}");
        }
    });
}
