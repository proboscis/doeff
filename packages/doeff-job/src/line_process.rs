//! `LineProcess` and `CutLine`: the Python face of [`crate::line_child`].

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use pyo3::exceptions::{PyBufferError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyTuple;

use crate::cpu_time::cpu_ms;
use crate::line_child::command::ChildCommand;
use crate::line_child::lines::{limited, Line, LineLimit};
use crate::line_child::process::Signal;
use crate::line_child::{Event, LineChild, Listener, Start};

/// The longest line handed on whole unless the caller says otherwise, in bytes with its newline.
const LINE_CAP_BYTES: usize = 64 * 1024 * 1024;
/// The time a child has after each step of the ladder that takes it down.
const GRACE_SECONDS: f64 = 5.0;

/// A line over the cap: `head` = its first bytes as text (empty when none are kept), `size` = its size in bytes with its newline.
#[pyclass(frozen, eq, get_all, module = "doeff_job")]
#[derive(PartialEq, Eq)]
pub struct CutLine {
    head: String,
    size: usize,
}

#[pymethods]
impl CutLine {
    /// A cut line of `size` bytes that began with `head`.
    #[new]
    #[pyo3(signature = (*, head, size))]
    fn new(head: String, size: usize) -> Self {
        CutLine { head, size }
    }

    /// The size of the line with how much of its head was kept.
    fn __repr__(&self) -> String {
        format!("CutLine(size={}, head of {} characters)", self.size, self.head.chars().count())
    }
}

/// `line` as Python sees it: a `str`, or a `CutLine` when it was over the cap.
fn python_line(py: Python<'_>, line: Line) -> PyResult<Py<PyAny>> {
    match line {
        Line::Whole(text) => Ok(text.into_pyobject(py)?.into_any().unbind()),
        Line::Cut { head, size } => Ok(Py::new(py, CutLine { head, size })?.into_any()),
    }
}

/// `line` under the cap a `LineProcess` applies to its own output, for a line another process carried: a `str`, or a `CutLine` over the cap.
#[pyfunction]
#[pyo3(signature = (line, *, cap, kept_head = 0))]
pub fn capped_line(py: Python<'_>, line: String, cap: usize, kept_head: usize) -> PyResult<Py<PyAny>> {
    python_line(py, limited(line, LineLimit { cap, kept_head }))
}

/// The Python callables a child tells. Nothing is called once the interpreter is ending.
struct Callbacks {
    on_line: Py<PyAny>,
    on_exit: Py<PyAny>,
    on_down: Py<PyAny>,
}

impl Callbacks {
    /// The callable `event` is for with its arguments, or the error of making them.
    fn call_for<'py>(&self, py: Python<'py>, event: Event) -> PyResult<(&Bound<'py, PyAny>, Bound<'py, PyTuple>)> {
        Ok(match event {
            Event::Line(line) => (self.on_line.bind(py), (python_line(py, line)?,).into_pyobject(py)?),
            Event::Ended { code, stderr_tail } => (self.on_exit.bind(py), (code, stderr_tail).into_pyobject(py)?),
            Event::Changed => (self.on_down.bind(py), PyTuple::empty(py)),
        })
    }
}

impl Listener for Callbacks {
    /// Call the callable `event` is for. What it raises is reported as unraisable and is the reason answered.
    fn tell(&self, event: Event) -> Result<(), String> {
        let told = Python::try_attach(|py| {
            let answer = self.call_for(py, event).and_then(|(callable, arguments)| callable.call1(arguments).map(|_| ()));
            answer.map_err(|error| {
                let why = error.to_string();
                error.write_unraisable(py, None);
                why
            })
        });
        told.unwrap_or(Ok(()))
    }
}

/// A child process that talks in lines (`doeff_job.pyi` says what each callback is told).
#[pyclass(frozen, module = "doeff_job")]
pub struct LineProcess {
    child: LineChild,
}

#[pymethods]
impl LineProcess {
    /// Start the child. Raises `OSError` when it cannot be started, `ValueError` for a cap of 0 or a negative grace.
    #[new]
    #[pyo3(signature = (argv, cwd, env, on_line, on_exit, on_down, *, name, line_cap = LINE_CAP_BYTES, kept_head = 0, grace_seconds = GRACE_SECONDS))]
    #[allow(clippy::too_many_arguments)] // the Python signature; each is a separate thing the caller decides
    fn new(
        py: Python<'_>,
        argv: Vec<OsString>,
        cwd: OsString,
        env: BTreeMap<OsString, OsString>,
        on_line: Py<PyAny>,
        on_exit: Py<PyAny>,
        on_down: Py<PyAny>,
        name: String,
        line_cap: usize,
        kept_head: usize,
        grace_seconds: f64,
    ) -> PyResult<Self> {
        if line_cap == 0 {
            return Err(PyValueError::new_err("line_cap is a number of bytes and at least 1"));
        }
        let grace = Duration::try_from_secs_f64(grace_seconds).map_err(|error| PyValueError::new_err(format!("grace_seconds: {error}")))?;
        let start = Start { command: ChildCommand { argv, cwd, env }, name, limit: LineLimit { cap: line_cap, kept_head }, grace };
        let callbacks = Box::new(Callbacks { on_line, on_exit, on_down });
        Ok(LineProcess { child: py.detach(|| LineChild::start(start, callbacks))? })
    }

    /// The process id.
    #[getter]
    fn pid(&self) -> i32 {
        self.child.process().pid()
    }

    /// How many lines were longer than the cap.
    #[getter]
    fn cut_lines(&self) -> u64 {
        self.child.cut_lines()
    }

    /// Each signal sent with what the operating system answered, oldest first.
    #[getter]
    fn signal_answers(&self) -> Vec<String> {
        self.child.process().signal_answers()
    }

    /// Whether the child is not down.
    fn alive(&self) -> bool {
        self.child.process().exit_code().is_none()
    }

    /// The exit code, `-n` for a child ended by signal n, or `None` while it runs.
    fn exit_code(&self) -> Option<i32> {
        self.child.process().exit_code()
    }

    /// Whether `on_exit` was called or is being called: the exit code and the last lines of stderr are complete.
    fn exit_told(&self) -> bool {
        self.child.end_told()
    }

    /// The CPU time so far in milliseconds, or `None` where it cannot be read.
    fn cpu_ms(&self) -> Option<u64> {
        cpu_ms(self.child.process().pid())
    }

    /// The last lines of stderr so far.
    fn stderr_tail(&self) -> String {
        self.child.stderr_tail()
    }

    /// Queue one line for stdin, or drop it after `close_stdin`. Raises `BufferError` when the child left too much unread.
    fn send(&self, line: String) -> PyResult<()> {
        self.child.send(line).map_err(|full| PyBufferError::new_err(full.to_string()))
    }

    /// Give the child the end of file after the queued lines.
    fn close_stdin(&self) {
        self.child.close_stdin();
    }

    /// Send SIGINT. Returns whether it was sent (`False` for a child that is down).
    fn interrupt(&self) -> bool {
        self.child.process().signal(Signal::Interrupt)
    }

    /// Send SIGKILL. Returns whether it was sent (`False` for a child that is down).
    fn drop(&self) -> bool {
        self.child.process().signal(Signal::Kill)
    }

    /// Start taking the child down without waiting for it. Raises `OSError` when the thread for it cannot be started.
    fn retire(&self, py: Python<'_>) -> PyResult<()> {
        Ok(py.detach(|| self.child.retire())?)
    }

    /// Whether the ladder `retire` started is over.
    fn retire_finished(&self) -> bool {
        self.child.retire_finished()
    }
}

/// Add the names of this file to the Python module `m`. The error is Python's.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<LineProcess>()?;
    m.add_class::<CutLine>()?;
    m.add_function(wrap_pyfunction!(capped_line, m)?)?;
    m.add("LINE_CAP_BYTES", LINE_CAP_BYTES)?;
    m.add("GRACE_SECONDS", GRACE_SECONDS)
}
