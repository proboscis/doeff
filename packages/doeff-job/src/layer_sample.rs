//! The rise of a layer's memory while an environment is prepared, for a kernel without `memory.peak` (before 5.19).
//!
//! The worker reads the layer before it starts a preparation and once per tick while it runs, and hands the two numbers over in a file: the preparation
//! takes their difference for the memory it needed.

use pyo3::prelude::*;
use serde_json::Value;

/// The readings of a layer around one preparation (bytes the kernel cannot reclaim).
#[pyclass(frozen, get_all, eq, from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerSample {
    /// Before the preparation started.
    base: i64,
    /// The largest since.
    peak: i64,
}

#[pymethods]
impl LayerSample {
    /// The sample of a layer that held `base` bytes before and `peak` at most since.
    #[new]
    fn new(base: i64, peak: i64) -> Self {
        Self { base, peak }
    }

    /// The sample after one more reading, itself when that reading failed.
    fn raised(&self, now: Option<i64>) -> Self {
        Self { base: self.base, peak: now.map_or(self.peak, |now| self.peak.max(now)) }
    }

    /// The content of the file the preparation reads.
    fn to_json(&self) -> String {
        format!("{{\"baseBytes\": {}, \"peakBytes\": {}}}", self.base, self.peak)
    }

    /// The sample a file holds, or `None` for a content of another form.
    #[staticmethod]
    fn of_json(text: &str) -> Option<Self> {
        let row: Value = serde_json::from_str(text).ok()?;
        let bytes = |name: &str| row.get(name)?.as_i64().filter(|bytes| *bytes >= 0);
        Some(Self { base: bytes("baseBytes")?, peak: bytes("peakBytes")? })
    }
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<LayerSample>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_keeps_the_largest_reading() {
        let sample = LayerSample::new(10, 10).raised(Some(30)).raised(Some(20)).raised(None);
        assert_eq!(sample, LayerSample::new(10, 30));
        assert_eq!(LayerSample::of_json(&sample.to_json()), Some(sample));
    }

    #[test]
    fn a_content_of_another_form_is_no_sample() {
        for text in ["", "[]", "{\"baseBytes\": 1}", "{\"baseBytes\": 1, \"peakBytes\": true}", "{\"baseBytes\": -1, \"peakBytes\": 2}", "{\"baseBytes\": 1.5, \"peakBytes\": 2}"] {
            assert_eq!(LayerSample::of_json(text), None, "{text}");
        }
    }
}
