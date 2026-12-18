//! Host and guest end to end, each in its own terminal, with a fake agent
//! (no Claude needed). Runs on every terminal backend.

mod common;

use std::time::{Duration, Instant};

use common::*;
use coroh_termtest::Term;

#[test]
fn guest_watches_agent_and_chats() {
    each_backend(|backend, make| {
        let host_p = Person::new("hana");
        let guest_p = Person::new("gus");
        let agent = fake_agent(host_p.dir.path());
        let ticket_file = host_p.dir.path().join("ticket");
        let mut host = Term::spawn(
            format!("host-{backend}"),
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
        let started = Instant::now();
        host.wait_text("AGENT READY", T);
        let host_ready = started.elapsed();
        let (ticket, code) = read_ticket(&ticket_file, &mut host);
        let code = code.expect("join code line");

        let mut guest = Term::spawn(
            format!("guest-{backend}"),
            guest_p.cmd(&["join", &ticket, &code, "--no-relay"]),
            (100, 30),
            make,
        )
        .unwrap();
        // The guest is smaller than the host: its pane shows the bottom of the
        // agent screen (where Claude's prompt is), so the banner on row 0 may
        // be clipped. Wait for the guest's own bar instead.
        guest.wait_text("as gus", T);

        // Host types into the agent; the guest sees it mirrored.
        host_focus_agent(&mut host);
        host.type_text("mirror-check-1\r");
        host.wait_text("mirror-check-1", T);
        guest.wait_text("mirror-check-1", T);

        // The guest types in its own box; a room command round-trips.
        guest.type_text("hello from gus");
        guest.wait_text("❯ hello from gus", T);
        guest.send(b"\x15"); // Ctrl-U: clear the line
        guest.type_text("/who\r");
        let s = guest.wait_text("2 in room:", T);
        let row = &s.rows[s.find("2 in room:").unwrap()];
        assert!(row.contains("hana") && row.contains("host") && row.contains("gus"), "[{backend}] /who: {row}");

        // Modern terminals get every frame atomically (synchronized output),
        // so nothing half-drawn ever shows; old ones ignore the mode.
        for t in [&mut host, &mut guest] {
            let n = coroh_termtest::vt::unsynced_glyphs(t.transcript());
            if n > 0 {
                t.fail(&format!("{n} glyphs drawn outside synchronized output (mode 2026)"));
            }
        }
        // On Ghostty, coroh asks for the kitty keyboard protocol (so
        // Shift-Enter and friends arrive intact).
        if backend == "ghostty" {
            for t in [&mut host, &mut guest] {
                if !t.screen().modes.kitty_keyboard {
                    t.fail("kitty keyboard flags not pushed on a terminal that supports them");
                }
            }
        }

        // The terminal answered its queries quickly enough that the host's
        // first frame wasn't held up by a probe timeout.
        assert!(host_ready < Duration::from_secs(5), "[{backend}] host took {host_ready:?} to show the agent");

        // Ending the agent ends the session for everyone; both terminals come
        // back clean.
        host.send(b"\x04");
        host.wait_exit(T);
        assert_restored(&mut host);
        guest.wait_exit(T);
        assert_restored(&mut guest);
    });
}
