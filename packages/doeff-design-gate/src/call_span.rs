//! One OpenTelemetry span around a whole call of the gate: it opens where `main` dispatches and closes when the guard drops.
//!
//! The span is named `doeff-design-gate <subcommand>` and carries the attribute `cli.subcommand`. The environment's `TRACEPARENT` is its parent (the trace of the caller, such as an
//! `agora spot run`); without one the span starts a new trace. The span goes to stderr as one JSON line (src/call_span/stderr_lines.rs), so stdout keeps the answer of the call alone.

mod stderr_lines;

use std::collections::HashMap;

use opentelemetry::propagation::TextMapPropagator;
use opentelemetry::trace::{SpanKind, Tracer, TracerProvider};
use opentelemetry::{Context, KeyValue};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider, Span};
use stderr_lines::StderrLines;

/// The name of the instrumentation scope.
const SCOPE: &str = "doeff-design-gate";
/// The environment variable of the parent trace (W3C trace context).
const PARENT_VARIABLE: &str = "TRACEPARENT";

/// The span of one call and the provider that exports it. The span ends first when the guard drops (its line goes to stderr), then the provider shuts down.
pub(crate) struct CallSpan {
    _span: Span,
    _provider: SdkTracerProvider,
}

/// The context a `traceparent` value makes (a new root context if there is none or it cannot be read).
fn parent_of(traceparent: Option<String>) -> Context {
    let carrier: HashMap<String, String> = traceparent.into_iter().map(|value| ("traceparent".to_string(), value)).collect();
    TraceContextPropagator::new().extract(&carrier)
}

impl CallSpan {
    /// Opens the span of a call of `subcommand`, a child of the environment's `TRACEPARENT` if it names one.
    pub(crate) fn open(subcommand: &str) -> CallSpan {
        let provider = SdkTracerProvider::builder().with_sampler(Sampler::AlwaysOn).with_simple_exporter(StderrLines).build();
        let tracer = provider.tracer(SCOPE);
        let parent = parent_of(std::env::var(PARENT_VARIABLE).ok());
        let span = tracer
            .span_builder(format!("{} {}", SCOPE, subcommand))
            .with_kind(SpanKind::Internal)
            .with_attributes(vec![KeyValue::new("cli.subcommand", subcommand.to_string())])
            .start_with_context(&tracer, &parent);
        CallSpan { _span: span, _provider: provider }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::trace::TraceContextExt;

    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    #[test]
    fn a_traceparent_is_the_parent_and_no_traceparent_is_a_new_root() {
        let parent = parent_of(Some(format!("00-{}-00f067aa0ba902b7-01", TRACE)));
        assert_eq!(parent.span().span_context().trace_id().to_string(), TRACE);
        assert!(!parent_of(None).span().span_context().is_valid());
        assert!(!parent_of(Some("not a traceparent".to_string())).span().span_context().is_valid());
    }
}
