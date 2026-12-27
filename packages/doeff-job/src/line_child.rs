//! A child process that talks in lines: one line in on stdin, one line out on stdout.
//!
//! The command-line agents are long-lived children of this shape. Their handlers differ in what a line means. How the child is started, read, capped
//! and taken down is the same for all of them, so it lives here once.
//!
//! - **Reading and writing are separate threads.** A reader that also wrote would stop reading while the child is not reading its stdin.
//! - **A line has a cap.** A line over the cap is reduced to its first bytes and its size, so what is held in memory is set by the cap and not by the
//!   child ([`lines`]).
//! - **Taking down is a ladder**: end of file on stdin, then SIGTERM, then SIGKILL, with a grace after each ([`LineChild::retire`]).
//! - **A signal never reaches another process** ([`process::Process`]).
//! - **A listener that fails takes the child down.** A child whose output nobody reads would block on a full pipe and look alive.

pub mod command;
mod input;
pub mod lines;
mod listener;
mod output;
pub mod process;
mod retirement;
mod stderr_tail;
mod watched;

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use command::ChildCommand;
use input::Input;
use lines::LineLimit;
use output::Output;
use process::{Process, Signal};
use retirement::Retirement;

pub use input::Full;
pub use listener::{Event, Listener};

/// How one child is run: its command under a thread name, a limit on its lines, a grace for each step of its taking down.
pub struct Start {
    pub command: ChildCommand,
    /// The name the threads carry, so a thread dump says whose they are.
    pub name: String,
    pub limit: LineLimit,
    pub grace: Duration,
}

/// The parts the threads of one child share.
struct Shared {
    name: String,
    process: Process,
    input: Input,
    output: Output,
    retirement: Retirement,
}

/// A child that talks in lines.
#[derive(Clone)]
pub struct LineChild(Arc<Shared>);

impl LineChild {
    /// Start the child `start` describes, whose events `listener` is told. The error is that of the operating system.
    pub fn start(start: Start, listener: Box<dyn Listener>) -> io::Result<LineChild> {
        let mut spawned = start.command.spawn()?;
        let (stdin, stdout, stderr) = (spawned.stdin.take(), spawned.stdout.take(), spawned.stderr.take());
        let child = LineChild(Arc::new(Shared {
            name: start.name,
            process: Process::new(spawned.id()),
            input: Input::default(),
            output: Output::new(listener),
            retirement: Retirement::new(start.grace),
        }));
        let limit = start.limit;
        child
            .on_thread("exit", LineChild::watch_exit)
            .and_then(|()| child.on_thread("stdin", move |child| child.0.input.write_to(stdin.expect("stdin is piped"))))
            .and_then(|()| child.on_thread("stderr", move |child| child.0.output.read_stderr(stderr.expect("stderr is piped"))))
            .and_then(|()| {
                child.on_thread("stdout", move |child| {
                    let all_told = child.0.output.read_stdout(stdout.expect("stdout is piped"), limit);
                    child.finish(all_told);
                })
            })
            .map_err(|error| {
                child.0.process.signal(Signal::Kill);
                error
            })?;
        Ok(child)
    }

    /// The process of the child.
    pub fn process(&self) -> &Process {
        &self.0.process
    }

    /// How many lines were over the cap.
    pub fn cut_lines(&self) -> u64 {
        self.0.output.cut_lines()
    }

    /// The last lines of stderr so far, followed by why the listener failed if it did.
    pub fn stderr_tail(&self) -> String {
        self.0.output.stderr_so_far()
    }

    /// Whether the listener was told the end or is being told it.
    pub fn end_told(&self) -> bool {
        self.0.output.end_told()
    }

    /// Queue one line for stdin, or drop it when the end of file was asked for. The error is that the child left too much unread.
    pub fn send(&self, line: String) -> Result<(), Full> {
        self.0.input.send(line)
    }

    /// Give the child the end of file on stdin after the queued lines.
    pub fn close_stdin(&self) {
        self.0.input.close();
    }

    /// Start taking the child down on a thread of its own, unless that was started before. The error is that of starting the thread.
    pub fn retire(&self) -> io::Result<()> {
        if !self.begin_retiring() {
            return Ok(());
        }
        self.on_thread("retire", LineChild::climb).map_err(|error| {
            self.0.retirement.give_back();
            error
        })
    }

    /// Whether the ladder is over (`false` when it was not started).
    pub fn retire_finished(&self) -> bool {
        self.0.retirement.is_over()
    }

    /// Whether the caller is the one to take the child down, which has the end of file on stdin from here on.
    fn begin_retiring(&self) -> bool {
        let first = self.0.retirement.begin();
        if first {
            self.close_stdin();
        }
        first
    }

    /// Climb the ladder, telling the listener when it is over.
    fn climb(&self) {
        self.0.retirement.take_down(&self.0.process);
        self.0.retirement.finish();
        self.0.output.tell_change();
    }

    /// Run `body` with this child on a thread named after the child and `role`. The error is that of starting the thread.
    fn on_thread(&self, role: &str, body: impl FnOnce(&LineChild) + Send + 'static) -> io::Result<()> {
        let child = self.clone();
        thread::Builder::new().name(format!("{}-{role}", self.0.name)).spawn(move || body(&child)).map(|_| ())
    }

    /// Reap the child when it ends, letting the thread of its stdin go and telling the listener without waiting for the end of stdout.
    fn watch_exit(&self) {
        self.0.process.reap();
        self.close_stdin();
        self.0.output.tell_change();
    }

    /// Tell the end of the child once it is down. Unless `all_told`, nobody reads the child any more: it is taken down first, which bounds the wait.
    fn finish(&self, all_told: bool) {
        if all_told {
            self.0.process.down_within(Duration::MAX);
        } else if self.begin_retiring() {
            self.climb();
        } else {
            self.0.retirement.wait_for_climber();
        }
        self.0.output.tell_end(self.0.process.exit_code());
    }
}

#[cfg(test)]
mod tests;
