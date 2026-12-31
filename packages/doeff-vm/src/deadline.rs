//! The process's deadline clock: one OS thread that calls a Python function when a deadline passes.
//!
//! Why it is a Rust thread: a deadline on a call that starts a child process has to fire even when
//! no Python thread can start (the starter of the offload threads is stuck, or the start of the
//! child itself does not return). `threading.Timer` starts a Python thread per deadline, so it
//! would be held up together with the call it guards. This thread is started once, by the first
//! deadline of the process, and then only waits on a condition variable.
//!
//! The time is the OS monotonic clock (`Instant`), the clock of Python's `time.monotonic`.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::MutexExt;

use crate::python_call::PythonCall;

/// The key that orders the armed deadlines of a clock.
///
/// Its time comes first; the number it was armed with separates deadlines of the same time.
type Place = (Instant, u64);

/// The deadlines one clock still waits for.
///
/// The map keeps the earliest first; `next` numbers the next one.
struct Armed<T> {
    waiting: BTreeMap<Place, T>,
    next: u64,
}

/// Deadlines waited for by one thread. An item is handed to the thread's `fire` once, when its
/// time comes, or handed back by `disarm` — never both.
struct DeadlineClock<T> {
    armed: Mutex<Armed<T>>,
    changed: Condvar,
}

impl<T: Send + 'static> DeadlineClock<T> {
    /// Start the thread that waits. It runs until the process ends.
    fn start(fire: impl Fn(T) + Send + 'static) -> io::Result<Arc<Self>> {
        let clock = Arc::new(Self {
            armed: Mutex::new(Armed { waiting: BTreeMap::new(), next: 0 }),
            changed: Condvar::new(),
        });
        let waited = Arc::clone(&clock);
        std::thread::Builder::new()
            .name("doeff-deadlines".to_string())
            .spawn(move || loop {
                // The lock is let go of before `fire` runs: it may arm or disarm.
                let due = waited.next_due();
                fire(due);
            })?;
        Ok(clock)
    }

    /// Lock the armed deadlines. No code of a caller runs under this lock, so a poisoned one is still whole.
    fn lock(&self) -> MutexGuard<'_, Armed<T>> {
        self.armed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hand `item` to `fire` at `at`. The answer is what `disarm` takes.
    fn arm(&self, at: Instant, item: T) -> Place {
        let mut armed = self.lock();
        let place = (at, armed.next);
        armed.next += 1;
        armed.waiting.insert(place, item);
        // The thread sleeps until the earliest deadline, so only a new earliest one wakes it.
        if armed.waiting.keys().next() == Some(&place) {
            self.changed.notify_one();
        }
        place
    }

    /// Take a deadline out before its time. `None`: it was already handed over or taken out.
    fn disarm(&self, place: &Place) -> Option<T> {
        self.lock().waiting.remove(place)
    }

    /// Wait for the earliest deadline to pass and take its item out.
    fn next_due(&self) -> T {
        let mut armed = self.lock();
        loop {
            let now = Instant::now();
            let left = match armed.waiting.first_entry() {
                Some(first) if first.key().0 <= now => return first.remove(),
                Some(first) => Some(first.key().0 - now),
                None => None,
            };
            armed = match left {
                Some(left) => {
                    self.changed.wait_timeout(armed, left).unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(armed).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

/// The clock whose items are Python functions.
type PyDeadlineClock = DeadlineClock<Py<PyAny>>;

/// The clock of this process, with the process id it was started in: the child of a fork has the
/// value but not the thread, so it starts its own.
static PROCESS_CLOCK: Mutex<Option<(u32, Arc<PyDeadlineClock>)>> = Mutex::new(None);

/// Call the Python function of a passed deadline. Its error has no caller to go to, so it is
/// reported as unraisable. Nothing is called once the interpreter is shutting down.
fn call_due(call: Py<PyAny>) {
    Python::try_attach(move |py| {
        let call = call.bind(py);
        if let Err(error) = call.call_python(()) {
            error.write_unraisable(py, Some(call));
        }
    });
}

fn process_clock(py: Python<'_>) -> PyResult<Arc<PyDeadlineClock>> {
    let mut kept = PROCESS_CLOCK.lock_py_attached(py).unwrap_or_else(PoisonError::into_inner);
    let pid = std::process::id();
    if let Some((started_in, clock)) = kept.as_ref() {
        if *started_in == pid {
            return Ok(Arc::clone(clock));
        }
    }
    let clock = DeadlineClock::start(call_due)
        .map_err(|error| PyRuntimeError::new_err(format!("cannot start the deadline thread: {error}")))?;
    *kept = Some((pid, Arc::clone(&clock)));
    Ok(clock)
}

/// One armed deadline, the answer of `call_after`.
#[pyclass(name = "ArmedDeadline", module = "doeff_vm.doeff_vm", frozen)]
pub struct PyArmedDeadline {
    clock: Arc<PyDeadlineClock>,
    place: Place,
}

#[pymethods]
impl PyArmedDeadline {
    /// Take the deadline out. True: its function will not be called. False: the call has begun
    /// (it may still be running), or the deadline was already taken out.
    fn cancel(&self) -> bool {
        // The function is dropped here, after the clock's lock is let go of.
        self.clock.disarm(&self.place).is_some()
    }
}

/// Call `call()` on the process's deadline thread once `seconds` have passed, unless the answer's
/// `cancel` takes it out first. `call` must not wait: the other deadlines are held up while it runs.
#[pyfunction]
#[pyo3(name = "_call_after")]
pub fn call_after(py: Python<'_>, seconds: f64, call: Py<PyAny>) -> PyResult<PyArmedDeadline> {
    let at = Duration::try_from_secs_f64(seconds)
        .ok()
        .and_then(|wait| Instant::now().checked_add(wait))
        .ok_or_else(|| PyValueError::new_err(format!("not a number of seconds to wait: {seconds}")))?;
    let clock = process_clock(py)?;
    let place = clock.arm(at, call);
    Ok(PyArmedDeadline { clock, place })
}

#[cfg(test)]
mod tests {
    use super::DeadlineClock;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Longer than any wait a passing test makes.
    const LIMIT: Duration = Duration::from_secs(10);
    const FAR: Duration = Duration::from_secs(3600);

    fn clock() -> (Arc<DeadlineClock<&'static str>>, Receiver<(&'static str, Instant)>) {
        let (sender, fired) = channel();
        let clock = DeadlineClock::start(move |item| {
            let _ = sender.send((item, Instant::now()));
        })
        .expect("the thread starts");
        (clock, fired)
    }

    #[test]
    fn deadlines_fire_in_the_order_of_their_time_and_not_before_it() {
        let (clock, fired) = clock();
        let now = Instant::now();
        let (early, late) = (now + Duration::from_millis(20), now + Duration::from_millis(60));
        clock.arm(late, "late");
        clock.arm(early, "early");
        let first = fired.recv_timeout(LIMIT).expect("the early one fires");
        let second = fired.recv_timeout(LIMIT).expect("the late one fires");
        assert_eq!((first.0, second.0), ("early", "late"));
        assert!(first.1 >= early && second.1 >= late);
    }

    #[test]
    fn an_earlier_deadline_wakes_a_thread_that_waits_for_a_later_one() {
        let (clock, fired) = clock();
        clock.arm(Instant::now() + FAR, "far");
        assert!(fired.recv_timeout(Duration::from_millis(50)).is_err());
        clock.arm(Instant::now(), "now");
        assert_eq!(fired.recv_timeout(LIMIT).expect("the new one fires").0, "now");
    }

    #[test]
    fn a_deadline_is_either_fired_or_disarmed_once() {
        let (clock, fired) = clock();
        let kept = clock.arm(Instant::now() + FAR, "kept");
        assert_eq!(clock.disarm(&kept), Some("kept"));
        assert_eq!(clock.disarm(&kept), None);
        let past = clock.arm(Instant::now(), "past");
        assert_eq!(fired.recv_timeout(LIMIT).expect("it fires").0, "past");
        assert_eq!(clock.disarm(&past), None);
    }

    #[test]
    fn deadlines_at_the_same_time_all_fire() {
        let (clock, fired) = clock();
        let at = Instant::now() + Duration::from_millis(10);
        clock.arm(at, "one");
        clock.arm(at, "two");
        let seen = [fired.recv_timeout(LIMIT).unwrap().0, fired.recv_timeout(LIMIT).unwrap().0];
        assert_eq!(seen, ["one", "two"]);
    }
}
