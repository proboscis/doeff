fn called_past_the_guard(callable: &Bound<'_, PyAny>, py: Python<'_>) -> PyResult<()> {
    callable.call0()?;
    callable.call1((1,))?;
    callable.call_method1("close", (1,))?;
    self.callable.bind(py).call(args, None)?;
    self.callable
        .bind(py)
        .call(args, None)?;
    unsafe { pyo3::ffi::PyObject_Call(callable.as_ptr(), args.as_ptr(), std::ptr::null_mut()) };
    unsafe { ffi::PyIter_Send(callable.as_ptr(), args.as_ptr(), &mut result) };
    Ok(())
}

fn called_through_the_guard(callable: &Bound<'_, PyAny>, py: Python<'_>) -> PyResult<()> {
    callable.call_python((1,))?;
    callable.call_python_with(&args, None)?;
    callable.call_python_method(pyo3::intern!(py, "close"), ())?;
    vm_callable.call(vec![])
}
