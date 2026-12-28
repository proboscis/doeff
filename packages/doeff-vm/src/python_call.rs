//! Calls from the VM into Python code. Every call of a Python object in this crate goes through here (semgrep: doeff-vm-python-is-called-guarded).
//!
//! Python up to 3.13 ends a daemon thread that asks for the GIL after the interpreter has begun to finalize: it calls `pthread_exit`, which
//! unwinds the thread's stack. An unwind that reaches a Rust frame aborts the process, so a program that had finished ended with SIGABRT
//! when a daemon thread was still inside a run. The calls here stop such a thread for good where the unwind enters Rust, as Python 3.14
//! does by itself. pyo3 guards the two functions that take the GIL the same way (rust-lang/rust#135929), but not the ones that run code.

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString, PyTuple};

/// Stops the current thread for good when it is dropped, that is when an unwind reaches the call it guards.
struct StopThread;

impl Drop for StopThread {
    fn drop(&mut self) {
        loop {
            std::thread::park();
        }
    }
}

type CallFunction = unsafe extern "C-unwind" fn(
    *mut ffi::PyObject,
    *mut ffi::PyObject,
    *mut ffi::PyObject,
) -> *mut ffi::PyObject;
type SendFunction = unsafe extern "C-unwind" fn(
    *mut ffi::PyObject,
    *mut ffi::PyObject,
    *mut *mut ffi::PyObject,
) -> ffi::PySendResult;

unsafe extern "C-unwind" {
    fn PyObject_Call(
        callable: *mut ffi::PyObject,
        args: *mut ffi::PyObject,
        kwargs: *mut ffi::PyObject,
    ) -> *mut ffi::PyObject;
    fn PyIter_Send(
        iter: *mut ffi::PyObject,
        value: *mut ffi::PyObject,
        result: *mut *mut ffi::PyObject,
    ) -> ffi::PySendResult;
}

static CALL: CallFunction = PyObject_Call;
static SEND: SendFunction = PyIter_Send;

/// The answer of `function`, called with a guard around it that stops the thread when an unwind comes out.
///
/// The address is read with a volatile load so that the compiler cannot see which function it calls: pyo3-ffi declares the same symbols as
/// "C", which says that no unwind comes out of them, and link-time optimization then drops the guard of a direct call.
fn guarded<F: Copy, R>(function: &'static F, call: impl FnOnce(F) -> R) -> R {
    // SAFETY: a reference to a static is valid and aligned.
    let function = unsafe { std::ptr::read_volatile(function) };
    let guard = StopThread;
    let answer = call(function);
    std::mem::forget(guard);
    answer
}

/// Calls of a Python object from the VM.
pub(crate) trait PythonCall<'py> {
    /// The answer of `self(*args, **kwargs)`, or the error it raised.
    fn call_python_with(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>>;

    /// The answer of `self(*args)`, or the error it raised.
    fn call_python<A>(&self, args: A) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>;

    /// The answer of `self.name(*args)`, or the error the lookup or the call raised.
    fn call_python_method<A>(&self, name: &Bound<'py, PyString>, args: A) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>;
}

impl<'py> PythonCall<'py> for Bound<'py, PyAny> {
    fn call_python_with(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = kwargs.map_or(std::ptr::null_mut(), |kwargs| kwargs.as_ptr());
        // SAFETY: the arguments are live objects held by the caller; the answer is a new reference, or NULL with the error set.
        unsafe {
            let answer = guarded(&CALL, |call| call(self.as_ptr(), args.as_ptr(), kwargs));
            Bound::from_owned_ptr_or_err(self.py(), answer)
        }
    }

    fn call_python<A>(&self, args: A) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>,
    {
        let args = args.into_pyobject(self.py()).map_err(Into::into)?;
        self.call_python_with(&args, None)
    }

    fn call_python_method<A>(&self, name: &Bound<'py, PyString>, args: A) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>,
    {
        self.getattr(name)?.call_python(args)
    }
}

/// Sends `value` into `generator`: the status `PyIter_Send` answers and the object it leaves (a new reference, NULL on an error).
pub(crate) fn send(
    generator: &Bound<'_, PyAny>,
    value: &Bound<'_, PyAny>,
) -> (ffi::PySendResult, *mut ffi::PyObject) {
    let mut result: *mut ffi::PyObject = std::ptr::null_mut();
    // SAFETY: `generator` and `value` are live objects held by the caller.
    let status = guarded(&SEND, |send| unsafe {
        send(generator.as_ptr(), value.as_ptr(), &mut result)
    });
    (status, result)
}
