//! The child of these tests is /bin/sh: what is tested is the life of the process, not what its lines mean.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;

use super::lines::Line;
use super::stderr_tail::STDERR_TAIL_LINES;
use super::*;

const LIMIT: LineLimit = LineLimit { cap: 64, kept_head: 4 };
const LONG: Duration = Duration::from_secs(20);

/// Passes on what it is told, refusing the line "refuse".
struct Ear(Mutex<Sender<Event>>);

impl Listener for Ear {
    fn tell(&self, event: Event) -> Result<(), String> {
        let refused = event == whole("refuse\n");
        let _ = self.0.lock().unwrap().send(event);
        if refused { Err("no".into()) } else { Ok(()) }
    }
}

fn child_of(script: &str, grace: Duration) -> (LineChild, Receiver<Event>) {
    let (sender, receiver) = channel();
    let start = start_of(&["/bin/sh", "-c", script], grace);
    (LineChild::start(start, Box::new(Ear(Mutex::new(sender)))).unwrap(), receiver)
}

fn start_of(argv: &[&str], grace: Duration) -> Start {
    let env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
    let command = ChildCommand { argv: argv.iter().map(OsString::from).collect(), cwd: "/".into(), env };
    Start { command, name: "test".into(), limit: LIMIT, grace }
}

/// The next line or the end that is told.
fn next(told: &Receiver<Event>) -> Event {
    loop {
        match told.recv_timeout(LONG).unwrap() {
            Event::Changed => {}
            event => return event,
        }
    }
}

fn whole(text: &str) -> Event {
    Event::Line(Line::Whole(text.into()))
}

fn ended(code: i32, tail: &str) -> Event {
    Event::Ended { code: Some(code), stderr_tail: tail.into() }
}

#[test]
fn it_answers_line_by_line_and_ends_on_end_of_file() {
    let (child, told) = child_of("exec cat", LONG);
    child.send("one".into()).unwrap();
    assert_eq!(next(&told), whole("one\n"));
    assert_eq!(child.process().exit_code(), None);
    assert!(!child.end_told());
    child.send("two\n".into()).unwrap();
    child.retire().unwrap();
    child.send("after the end of file".into()).unwrap();
    assert_eq!(next(&told), whole("two\n"));
    assert_eq!(next(&told), ended(0, ""));
    while !child.retire_finished() {
        assert_eq!(told.recv_timeout(LONG).unwrap(), Event::Changed, "the end of the ladder is told");
    }
    assert!(child.process().signal_answers().is_empty(), "the end of file was enough");
    child.retire().unwrap();
    assert!(child.retire_finished(), "asking again does not start over");
    assert!(!child.process().signal(Signal::Kill), "a child that is down gets no signal");
}

#[test]
fn the_end_says_the_code_and_the_last_lines_of_stderr() {
    let (child, told) = child_of("i=0; while [ $i -lt 30 ]; do echo line $i >&2; i=$((i+1)); done; exit 3", LONG);
    let Event::Ended { code, stderr_tail: tail } = next(&told) else { panic!("no line was written") };
    assert_eq!(code, Some(3));
    assert_eq!(tail.lines().count(), STDERR_TAIL_LINES);
    assert!(tail.ends_with("line 29"), "{tail}");
    assert_eq!(child.process().exit_code(), Some(3));
    assert!(child.end_told());
}

#[test]
fn a_child_that_ignores_everything_but_sigkill_is_killed() {
    let (child, told) = child_of("trap '' TERM; echo ready; while :; do sleep 0.05; done", Duration::from_millis(200));
    assert_eq!(next(&told), whole("ready\n"));
    child.retire().unwrap();
    child.retire().unwrap();
    assert_eq!(next(&told), ended(-libc::SIGKILL, ""));
    assert_eq!(child.process().signal_answers(), ["SIGTERM=sent", "SIGKILL=sent"]);
}

#[test]
fn a_line_over_the_cap_is_cut_and_counted() {
    let (child, told) = child_of("printf '%0100d\\nok\\n' 0", LONG);
    assert_eq!(next(&told), Event::Line(Line::Cut { head: "0000".into(), size: 101 }));
    assert_eq!(next(&told), whole("ok\n"));
    assert_eq!(child.cut_lines(), 1);
}

#[test]
fn a_listener_that_fails_takes_the_child_down_and_the_end_says_why() {
    let (child, told) = child_of("echo refuse; exec cat", LONG);
    assert_eq!(next(&told), whole("refuse\n"));
    assert_eq!(next(&told), ended(0, "stdout reader failed: no"));
    assert!(child.retire_finished());
}

#[test]
fn a_child_that_ended_by_itself_leaves_no_thread_behind() {
    let (child, told) = child_of("exit 0", LONG);
    drop(child);
    let last = loop {
        if let Err(why) = told.recv_timeout(LONG) {
            break why;
        }
    };
    assert_eq!(last, RecvTimeoutError::Disconnected, "each thread holds the listener until it ends");
}

#[test]
fn a_grandchild_that_keeps_stdout_open_does_not_hide_that_the_child_is_down() {
    let (child, _told) = child_of("sleep 5 & exit 0", LONG);
    assert!(child.process().down_within(Duration::from_secs(4)));
}

#[test]
fn a_program_that_is_not_there_is_an_error() {
    let error = LineChild::start(start_of(&["/no/such/program"], LONG), Box::new(Ear(Mutex::new(channel().0)))).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}
