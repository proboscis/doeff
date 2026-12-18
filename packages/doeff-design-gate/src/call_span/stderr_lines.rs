//! The exporter that writes each finished span to stderr as one JSON line.

use std::collections::BTreeMap;
use std::io::Write;
use std::time::SystemTime;

use opentelemetry::trace::SpanId;
use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use serde::Serialize;

/// The exporter of the gate's spans (stderr only, so stdout keeps the answer of the call).
#[derive(Debug)]
pub(super) struct StderrLines;

/// The hex ids of a span: its trace, itself, its parent (none for a root).
#[derive(Debug, Serialize)]
struct SpanIds {
    trace_id: String,
    span_id: String,
    parent_span_id: Option<String>,
}

/// When a span ran: the nanoseconds since the Unix epoch at its start and at its end.
#[derive(Debug, Serialize)]
struct SpanWindow {
    start_unix_nano: u64,
    end_unix_nano: u64,
}

/// The span as written. The ids and the window are flat in the JSON object.
#[derive(Debug, Serialize)]
struct SpanRecord {
    #[serde(flatten)]
    ids: SpanIds,
    name: String,
    #[serde(flatten)]
    window: SpanWindow,
    attributes: BTreeMap<String, String>,
}

/// One line of stderr: the record under the key `otel_span`.
#[derive(Debug, Serialize)]
struct SpanLine {
    otel_span: SpanRecord,
}

/// The nanoseconds since the Unix epoch of a time (0 for a time before it or too far after it).
fn nanos_of(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH).ok().and_then(|since| u64::try_from(since.as_nanos()).ok()).unwrap_or(0)
}

/// The record a finished span is written as.
fn record_of(span: &SpanData) -> SpanRecord {
    SpanRecord {
        ids: SpanIds {
            trace_id: span.span_context.trace_id().to_string(),
            span_id: span.span_context.span_id().to_string(),
            parent_span_id: (span.parent_span_id != SpanId::INVALID).then(|| span.parent_span_id.to_string()),
        },
        name: span.name.to_string(),
        window: SpanWindow { start_unix_nano: nanos_of(span.start_time), end_unix_nano: nanos_of(span.end_time) },
        attributes: span.attributes.iter().map(|pair| (pair.key.to_string(), pair.value.to_string())).collect(),
    }
}

/// The JSON line of a span.
fn line_of(span: &SpanData) -> Result<String, String> {
    serde_json::to_string(&SpanLine { otel_span: record_of(span) }).map_err(|error| error.to_string())
}

/// Writes the lines of the spans to stderr.
fn write_lines(batch: &[SpanData]) -> OTelSdkResult {
    let mut stderr = std::io::stderr().lock();
    for span in batch {
        let line = line_of(span).map_err(OTelSdkError::InternalFailure)?;
        writeln!(stderr, "{}", line).map_err(|error| OTelSdkError::InternalFailure(error.to_string()))?;
    }
    Ok(())
}

impl SpanExporter for StderrLines {
    /// Writes the finished spans to stderr as JSON lines.
    fn export(&self, batch: Vec<SpanData>) -> impl std::future::Future<Output = OTelSdkResult> + Send {
        std::future::ready(write_lines(&batch))
    }
}
