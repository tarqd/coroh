//! The engine's own dialog, as a mod raises it (`$.ui.ask`): wait for its
//! question, then answer as a person does.

use std::time::Duration;

use crate::{Screen, Term};

/// The start of the coroh mod's question before a host ends a session with a guest in it.
pub const END_QUESTION: &str = "End the session for everyone?";

/// Whether the dialog asking `question` is up. Without spaces, since a narrow terminal wraps it.
fn asks(s: &Screen, question: &str) -> bool {
    let squeeze = |t: &str| t.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    squeeze(&s.text()).contains(&squeeze(question))
}

/// Wait for the dialog asking `question`; the screen with it.
#[track_caller]
pub fn wait_question(t: &mut Term, question: &str, timeout: Duration) -> Screen {
    t.wait_until(&format!("the dialog asking {question:?}"), timeout, |s| asks(s, question));
    t.settle(Duration::from_millis(300), Duration::from_secs(2))
}

/// How long a person looks at a dialog here before they answer: the mod takes
/// a yes that comes too soon after the port question for a stray Enter.
const READS: Duration = Duration::from_millis(1500);

/// Press Enter on the dialog's first option, the yes, and wait for it to go.
#[track_caller]
pub fn say_yes(t: &mut Term, question: &str, timeout: Duration) {
    wait_question(t, question, timeout);
    t.pump(READS);
    t.send(b"\r");
    t.wait_until("the dialog gone", timeout, |s| !asks(s, question));
}

/// A host with a guest in types `/coroh stop` and confirms it.
#[track_caller]
pub fn end_session(t: &mut Term, timeout: Duration) {
    t.type_text("/coroh stop");
    t.pump(Duration::from_millis(300));
    t.send(b"\r");
    say_yes(t, END_QUESTION, timeout);
    t.wait_text("Session ended", timeout);
}
