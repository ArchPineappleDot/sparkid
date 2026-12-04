use std::cell::UnsafeCell;
use std::str::FromStr;

use pyo3::exceptions::{PyOverflowError, PyValueError};
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyInt, PyString};

use sparkid::{IdGenerator, ParseSparkIdError, SparkId, MAX_TIMESTAMP};

/// Length of a SparkId's binary form, in bytes.
const BINARY_LENGTH: usize = 16;

/// Allocate a Python string and write the SparkId directly into it.
///
/// On CPython, uses `PyUnicode_New(21, 127)` for a compact ASCII string, then
/// calls `SparkId::encode_utf8` to fill the buffer in place — no intermediate
/// copy. On PyPy, falls back to `PyString::new` (PyPy lacks the CPython
/// unicode internals API).
///
/// Returns `Err(MemoryError)` if CPython cannot allocate the string.
#[cfg(not(PyPy))]
#[inline(always)]
fn sparkid_to_pystring<'py>(py: Python<'py>, id: SparkId) -> PyResult<Bound<'py, PyString>> {
    // Length of a SparkId string, in characters (and bytes: the alphabet is ASCII).
    const ID_LENGTH: usize = 21;
    // Highest code point in the string; 127 makes CPython allocate compact ASCII.
    const MAX_CODE_POINT: ffi::Py_UCS4 = 127;
    unsafe {
        let ptr = ffi::PyUnicode_New(ID_LENGTH as ffi::Py_ssize_t, MAX_CODE_POINT);
        // Must be a real check, not a debug_assert: PyUnicode_New returns NULL
        // (with MemoryError set) on allocation failure, and writing through
        // PyUnicode_DATA(NULL) would be UB. This turns NULL into Err(PyErr)
        // before the pointer is dereferenced.
        let string = Bound::from_owned_ptr_or_err(py, ptr)?;
        let data = ffi::PyUnicode_DATA(string.as_ptr()) as *mut [u8; ID_LENGTH];
        id.encode_utf8(&mut *data);
        Ok(string.downcast_into_unchecked())
    }
}

#[cfg(PyPy)]
#[inline(always)]
fn sparkid_to_pystring<'py>(py: Python<'py>, id: SparkId) -> PyResult<Bound<'py, PyString>> {
    let id_str = id.as_str();
    Ok(PyString::new(py, &*id_str))
}

thread_local! {
    static LOCAL_GEN: UnsafeCell<IdGenerator> = UnsafeCell::new(IdGenerator::new());
}

/// Run `operation` with exclusive access to this thread's generator.
///
/// `operation` must only call `IdGenerator` methods: no Python, and no nested
/// `with_local_generator`. Convert the result to a Python object after this
/// returns, not inside `operation`.
#[inline(always)]
fn with_local_generator<T>(operation: impl FnOnce(&mut IdGenerator) -> T) -> T {
    LOCAL_GEN.with(|cell| {
        // SAFETY: `thread_local!` gives each OS thread its own cell, so no
        // other thread can alias it. Every caller's closure only calls
        // `IdGenerator` methods, which never reach `with_local_generator`,
        // so no second `&mut` can be created while this one is live.
        let generator = unsafe { &mut *cell.get() };
        operation(generator)
    })
}

/// Map a SparkId parse error to Python's `ValueError`.
///
/// `#[inline(always)]` makes each caller compile to the same machine code as a
/// hand-written `map_err` closure (a plain `#[inline]` generic got outlined).
#[inline(always)]
fn to_value_error(error: ParseSparkIdError) -> PyErr {
    PyValueError::new_err(error.to_string())
}

/// A validated `timestamp_ms` argument: an int in `0..=MAX_TIMESTAMP`.
///
/// Validating during argument extraction lets every out-of-range int raise the
/// same `ValueError`, including ints beyond `i64` (where a plain `i64`
/// parameter would raise `OverflowError` before any range check ran). The
/// range check matters because `next_id_at` panics past `MAX_TIMESTAMP`.
struct TimestampMs(u64);

impl<'py> FromPyObject<'py> for TimestampMs {
    fn extract_bound(object: &Bound<'py, PyAny>) -> PyResult<Self> {
        // Resolve `__index__` here, once, so any error it raises propagates
        // unchanged. After this, an `OverflowError` can only mean "too big
        // for i64". Ints skip this, as in PyO3's own `i64` extraction.
        let index;
        let integer = if object.is_instance_of::<PyInt>() {
            object
        } else {
            // SAFETY: `object` is a valid object pointer; a NULL result
            // (with the error set) becomes `Err` before any use.
            index = unsafe {
                Bound::from_owned_ptr_or_err(object.py(), ffi::PyNumber_Index(object.as_ptr()))?
            };
            &index
        };
        match integer.extract::<i64>() {
            Ok(timestamp_ms) if (0..=MAX_TIMESTAMP as i64).contains(&timestamp_ms) => {
                Ok(TimestampMs(timestamp_ms as u64))
            }
            Ok(timestamp_ms) => Err(out_of_range_error(timestamp_ms)),
            // Not formatting the value: CPython refuses to convert ints with
            // too many digits to decimal.
            Err(error) if error.is_instance_of::<PyOverflowError>(object.py()) => {
                Err(out_of_range_error("beyond 64-bit range"))
            }
            Err(error) => Err(error),
        }
    }
}

#[cold]
fn out_of_range_error(timestamp_ms: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(format!(
        "Timestamp out of range: {} (valid range: 0 to {})",
        timestamp_ms, MAX_TIMESTAMP
    ))
}

#[pyclass(name = "IdGenerator", subclass)]
struct PyIdGenerator {
    inner: IdGenerator,
}

#[pymethods]
impl PyIdGenerator {
    #[new]
    fn __new__() -> Self {
        PyIdGenerator {
            inner: IdGenerator::new(),
        }
    }

    fn __call__<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyString>> {
        let id = self.inner.next_id();
        sparkid_to_pystring(py, id)
    }

    // Takes `&Bound<Self>` rather than `&mut self` so the instance is borrowed
    // only after `timestamp_ms` is extracted. With `&mut self`, PyO3 borrows
    // first, and extraction can run arbitrary Python (`__index__`) while the
    // borrow is held: a re-entrant call would get "Already borrowed", and a
    // fork from there would leave the child's `reset()` unable to borrow.
    fn generate_at<'py>(
        slf: &Bound<'py, Self>,
        timestamp_ms: TimestampMs,
    ) -> PyResult<Bound<'py, PyString>> {
        let id = slf.try_borrow_mut()?.inner.next_id_at(timestamp_ms.0);
        sparkid_to_pystring(slf.py(), id)
    }

    fn reset(&mut self) {
        self.inner = IdGenerator::new();
    }
}

#[pyfunction]
fn generate_id(py: Python<'_>) -> PyResult<Bound<'_, PyString>> {
    let id = with_local_generator(|generator| generator.next_id());
    sparkid_to_pystring(py, id)
}

#[pyfunction]
fn generate_id_at(py: Python<'_>, timestamp_ms: TimestampMs) -> PyResult<Bound<'_, PyString>> {
    let id = with_local_generator(|generator| generator.next_id_at(timestamp_ms.0));
    sparkid_to_pystring(py, id)
}

#[pyfunction]
fn extract_timestamp_ms(id: &str) -> PyResult<u64> {
    let spark_id = SparkId::from_str(id).map_err(to_value_error)?;
    Ok(spark_id.timestamp_ms())
}

#[pyfunction]
fn to_bytes<'py>(py: Python<'py>, id: &str) -> PyResult<Bound<'py, PyBytes>> {
    let spark_id = SparkId::from_str(id).map_err(to_value_error)?;
    let bytes = spark_id.to_bytes();
    Ok(PyBytes::new(py, &bytes))
}

#[pyfunction]
fn from_bytes<'py>(py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyString>> {
    let bytes: [u8; BINARY_LENGTH] = data.try_into().map_err(|_| {
        PyValueError::new_err(format!(
            "invalid binary length: expected {BINARY_LENGTH}, got {}",
            data.len()
        ))
    })?;
    let spark_id = SparkId::from_bytes(bytes).map_err(to_value_error)?;
    sparkid_to_pystring(py, spark_id)
}

#[pyfunction]
fn reset_thread_local() {
    with_local_generator(|generator| *generator = IdGenerator::new());
}

/// `gil_used = false`: without it, PyO3 defaults to `true` and importing this
/// module re-enables the GIL process-wide on free-threaded CPython (3.13t+).
/// Running without the GIL is sound here because:
/// - `LOCAL_GEN` is a Rust `thread_local!`, so it was never shared between
///   threads; the GIL wasn't protecting it.
/// - No generator borrow (of `LOCAL_GEN` or of an instance) is held while
///   Python code runs: arguments are extracted before borrowing (see
///   `generate_at`), and the borrowed sections only run Rust code plus
///   `PyUnicode_New` and, if it fails, fetching its `MemoryError`. Neither
///   runs Python (pyo3's `PyErr::take` only calls `str()` on a
///   `PanicException`).
/// - `PyIdGenerator` methods borrow the instance mutably through PyO3's
///   atomic borrow flag, which turns concurrent use of one instance into
///   `RuntimeError` ("Already borrowed") rather than a data race. That fits
///   the documented contract: an instance is not thread-safe, so lock it
///   yourself if you share it.
/// - Fork: CPython stops the world in `PyOS_BeforeFork`. An attached thread
///   only pauses when it detaches or runs Python code, and neither happens
///   while a borrow is held. So no instance borrow can be held at fork time,
///   and the child's `reset()` loop cannot fail with "Already borrowed".
#[pymodule(gil_used = false)]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyIdGenerator>()?;
    m.add_function(wrap_pyfunction!(generate_id, m)?)?;
    m.add_function(wrap_pyfunction!(generate_id_at, m)?)?;
    m.add_function(wrap_pyfunction!(extract_timestamp_ms, m)?)?;
    m.add_function(wrap_pyfunction!(to_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(from_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(reset_thread_local, m)?)?;
    Ok(())
}
