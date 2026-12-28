//! Calls from the VM into Python code. Every call of a Python object in this crate goes through here (semgrep: doeff-vm-python-is-called-guarded).
//!
//! Python up to 3.13 ends a daemon thread that asks for the GIL after the interpreter has begun to finalize: it calls `pthread_exit`, which
//! unwinds the thread's stack. An unwind that reaches a Rust frame aborts the process, so a program that had finished ended with SIGABRT
//! when a daemon thread was still inside a run. The calls here stop such a thread for good where the unwind enters Rust, as Python 3.14
//! does by itself. pyo3 guards the two functions that take the GIL the same way (rust-lang/rust#135929), but not the ones that run code.

use std::mem::ManuallyDrop;

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString, PyTuple};

/// Stops the current thread for good when it is dropped, that is when an unwind reaches the call it guards.
struct StopThread;

impl Drop for StopThread {
    /// Parks the current thread and never returns.
    fn drop(&mut self) {
        loop {
            std::thread::park();
        }
    }
}

/// The type of `PyObject_Call`, declared as a function that an unwind can come out of.
type CallFunction = unsafe extern "C-unwind" fn(
    *mut ffi::PyObject,
    *mut ffi::PyObject,
    *mut ffi::PyObject,
) -> *mut ffi::PyObject;
/// The type of `PyIter_Send`, declared as a function that an unwind can come out of.
type SendFunction = unsafe extern "C-unwind" fn(
    *mut ffi::PyObject,
    *mut ffi::PyObject,
    *mut *mut ffi::PyObject,
) -> ffi::PySendResult;

unsafe extern "C-unwind" {
    /// Calls `callable(*args, **kwargs)`: a new reference to the answer, or NULL with the error set.
    fn PyObject_Call(
        callable: *mut ffi::PyObject,
        args: *mut ffi::PyObject,
        kwargs: *mut ffi::PyObject,
    ) -> *mut ffi::PyObject;
    /// Sends `value` into `iter`: the status, with a new reference to what it yielded or returned in `result` (NULL on an error).
    fn PyIter_Send(
        iter: *mut ffi::PyObject,
        value: *mut ffi::PyObject,
        result: *mut *mut ffi::PyObject,
    ) -> ffi::PySendResult;
}

/// `PyObject_Call`, kept in a static so that `address_of` can read it.
static CALL: CallFunction = PyObject_Call;
/// `PyIter_Send`, kept in a static so that `address_of` can read it.
static SEND: SendFunction = PyIter_Send;

/// The address in `function`, read so that the compiler cannot see which function it is.
///
/// pyo3-ffi declares the same symbols as "C", which says that no unwind comes out of them, and link-time optimization then drops the guard
/// around a direct call.
fn address_of<F: Copy>(function: &'static F) -> F {
    // SAFETY: a reference to a static is valid and aligned.
    unsafe { std::ptr::read_volatile(function) }
}

/// The answer of `call`, whose unwind stops the current thread for good.
fn guarded<R>(call: impl FnOnce() -> R) -> R {
    let guard = StopThread;
    // The guard is given up only after the call has returned.
    (call(), ManuallyDrop::new(guard)).0
}

/// Calls of a Python object from the VM.
pub(crate) trait PythonCall<'py> {
    /// The answer of `self(*args, **kwargs)`, or the error it raised.
    fn call_python_with(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>>;

    /// The answer of `self(*args)`, or the error that building `args` or the call raised.
    fn call_python<A>(&self, args: A) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>;

    /// The answer of `self.name(*args)`, or the error that the lookup, building `args` or the call raised.
    fn call_python_method<A>(
        &self,
        name: &Bound<'py, PyString>,
        args: A,
    ) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>;
}

impl<'py> PythonCall<'py> for Bound<'py, PyAny> {
    /// The answer of `self(*args, **kwargs)`, or the error it raised.
    fn call_python_with(
        &self,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = kwargs.map_or(std::ptr::null_mut(), |kwargs| kwargs.as_ptr());
        let call = address_of(&CALL);
        // SAFETY: the arguments are live objects held by the caller; the answer is a new reference, or NULL with the error set.
        unsafe {
            let answer = guarded(|| call(self.as_ptr(), args.as_ptr(), kwargs));
            Bound::from_owned_ptr_or_err(self.py(), answer)
        }
    }

    /// The answer of `self(*args)`, or the error that building `args` or the call raised.
    fn call_python<A>(&self, args: A) -> PyResult<Bound<'py, PyAny>>
    where
        A: IntoPyObject<'py, Target = PyTuple, Output = Bound<'py, PyTuple>>,
    {
        let args = args.into_pyobject(self.py()).map_err(Into::into)?;
        self.call_python_with(&args, None)
    }

    /// The answer of `self.name(*args)`, or the error that the lookup, building `args` or the call raised.
    fn call_python_method<A>(
        &self,
        name: &Bound<'py, PyString>,
        args: A,
    ) -> PyResult<Bound<'py, PyAny>>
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
    let send = address_of(&SEND);
    // SAFETY: `generator` and `value` are live objects held by the caller.
    let status = guarded(|| unsafe { send(generator.as_ptr(), value.as_ptr(), &mut result) });
    (status, result)
}
