//! The real Claude Code inside `coroh host`, against a mock Messages API
//! (no API key), with the coroh mod loaded. Runs on every terminal backend.
//! Skipped when there's no `claude` (CI sets COROH_E2E_REQUIRE_CLAUDE=1 to
//! make that a failure).

mod common;

use std::time::Duration;

use common::*;
use coroh_termtest::Term;
use coroh_termtest::claude::{self, ClaudeHome};
use coroh_termtest::mock::{MockApi, Reply};

/// What the mock "model" answers: a fixed marker per prompt, so the tests can
/// tell which turn a reply on screen belongs to.
fn script(r: &coroh_termtest::mock::Request) -> Reply {
    let text = r.last_user_text();
    Reply::Text(if text.contains("please help gus") {
        "REPLY-FOR-GUS-OK".into()
    } else if text.contains("hello from host") {
        "REPLY-FOR-HOST-OK".into()
    } else {
        "ok".into()
    })
}

#[test]
fn claude_host_and_guest() {
    let Some(bin) = claude::require() else { return };
    each_backend(|backend, make| {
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
        let mut host = Term::spawn(format!("claude-host-{backend}"), cmd, (110, 34), make).unwrap();
        host.wait_text("? for shortcuts", T);
        host_focus_agent(&mut host);

        // The host talks to Claude directly.
        host.type_text("hello from host");
        host.wait_text("hello from host", T);
        host.send(b"\r");
        mock.wait_for(T, |r| r.last_user_text().contains("hello from host"))
            .unwrap_or_else(|| host.fail("the mock never got the host's prompt"));
        host.wait_text("REPLY-FOR-HOST-OK", T);

        // Ghostty speaks the kitty keyboard protocol, so Shift-Enter is its
        // own key: a new line in Claude's prompt, not a submit.
        if backend == "ghostty" {
            host.type_text("line one");
            host.send(b"\x1b[13;2u"); // Shift-Enter (kitty, disambiguate)
            host.type_text("line two");
            host.wait_until("a two-line prompt", T, |s| match (s.find("line one"), s.find("line two")) {
                (Some(a), Some(b)) => b == a + 1,
                _ => false,
            });
            host.send(b"\r");
            mock.wait_for(T, |r| r.last_user_text().contains("line one\nline two"))
                .unwrap_or_else(|| host.fail("Shift-Enter didn't make a two-line prompt"));
        }

        // A guest joins (smaller terminal) and sees Claude's screen.
        let (ticket, code) = read_ticket(&tf, &mut host);
        let mut guest =
            Term::spawn(format!("claude-guest-{backend}"), guest_p.cmd(&["join", &ticket, &code.unwrap(), "--no-relay"]), (96, 30), make)
                .unwrap();
        guest.wait_text("as gus", T);
        guest.wait_text("REPLY-FOR-HOST-OK", T);

        // Room chat: the coroh mod draws it into Claude's transcript, so both
        // see it in the agent pane, and Claude is never asked.
        guest.type_text("room hello from gus\r");
        host.wait_text("room hello from gus", T);
        guest.wait_text("room hello from gus", T);
        assert!(
            mock.requests().iter().all(|r| !r.last_user_text().contains("room hello from gus")),
            "[{backend}] room chat reached the model"
        );

        // @claude from the guest: delivered through Claude's inbox socket,
        // framed as a coroh message, answered on everyone's screen.
        guest.send(b"\x1d"); // Ctrl-]: Enter now goes to @claude
        guest.wait_text("claude ^]", T);
        guest.type_text("please help gus\r");
        let req = mock
            .wait_for(T, |r| r.last_user_text().contains("please help gus"))
            .unwrap_or_else(|| guest.fail("the mock never got the guest's @claude"));
        let text = req.last_user_text();
        assert!(text.contains("<coroh-message"), "[{backend}] guest message not framed: {text}");
        guest.wait_text("REPLY-FOR-GUS-OK", T);
        host.wait_text("REPLY-FOR-GUS-OK", T);

        // Claude redraws a lot; coroh's frames stay atomic throughout.
        for t in [&mut host, &mut guest] {
            let n = coroh_termtest::vt::unsynced_glyphs(t.transcript());
            if n > 0 {
                t.fail(&format!("{n} glyphs drawn outside synchronized output (mode 2026)"));
            }
        }

        // The host's terminal shrinks: the PTY follows, Claude redraws, the
        // guest gets a fresh snapshot. No leftovers: one footer each.
        host.resize(100, 30);
        // Settled = Claude redrew for the new width (its right-aligned
        // "/effort" hint fits again; a stale, clipped frame cuts it off) and
        // its footer sits right above coroh's bar. (Ghostty keeps the bottom
        // rows when a screen shrinks, so the footer alone can be stale.)
        let settled = |s: &coroh_termtest::Screen| {
            let n = s.rows.len();
            s.rows[n - 1].contains("^]") && s.rows[n - 2].contains("? for shortcuts") && s.contains("/effort")
        };
        host.wait_until("Claude redrawn for the new size", T, settled);
        guest.wait_until("the guest showing the resized screen", T, |s| s.contains("? for shortcuts"));
        for t in [&mut host, &mut guest] {
            // Let late redraws land, then check: one footer, no leftovers.
            t.pump(Duration::from_millis(500));
            let footers = t.screen().rows.iter().filter(|r| r.contains("? for shortcuts")).count();
            if footers != 1 {
                t.fail(&format!("{footers} Claude footers after the resize"));
            }
        }
        guest.resize(80, 24);
        guest.wait_until("guest redrawn at 80x24", T, |s| {
            s.rows.len() == 24 && s.rows[23].contains("as gus") && s.rows.iter().filter(|r| r.contains("? for shortcuts")).count() == 1
        });

        // Quit from the host's chat (Ctrl-C twice); both terminals come back clean.
        host.send(b"\x1d");
        host.wait_text("coroh ^]", T);
        host.send(b"\x03");
        host.pump(Duration::from_millis(100));
        host.send(b"\x03");
        host.wait_exit(T);
        assert_restored(&mut host);
        guest.wait_exit(T);
        assert_restored(&mut guest);
    });
}
