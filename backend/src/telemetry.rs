/*
 * Copyright (C) 2026 Lordseriouspig
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU Affero General Public License as
 * published by the Free Software Foundation, either version 3 of the
 * License, or (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU Affero General Public License for more details.
 *
 * You should have received a copy of the GNU Affero General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

//! Shared helpers for joining structured logs, traces, and HTTP propagation.
//! this entire file was vibecoded when I asked for evaluation of my logs/metrics/traces, please dont kill me most of the server stuff isnt

use axum::http::HeaderMap;
use opentelemetry::global;

use opentelemetry::trace::{Status, TraceContextExt};
use opentelemetry::{Context, KeyValue};
use std::collections::HashMap;
use std::fmt::{self, Display};
use tracing::{Event, Level, Metadata, Span, Subscriber};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Json, Writer};
use tracing_subscriber::fmt::{FmtContext, format};
use tracing_subscriber::registry::LookupSpan;

/// Keep application spans regardless of log verbosity, but avoid shipping the
/// per-frame/per-key DEBUG and TRACE events as part of long-lived traces.
pub fn collect_trace_telemetry(metadata: &Metadata<'_>) -> bool {
    metadata.target().starts_with("backend")
        && (metadata.is_span() || *metadata.level() <= Level::INFO)
}

/// Extract an incoming W3C trace context without copying unrelated headers.
pub fn extract_trace_context(headers: &HeaderMap) -> Context {
    let carrier = ["traceparent", "tracestate"]
        .into_iter()
        .filter_map(|name| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(|value| (name.to_owned(), value.to_owned()))
        })
        .collect::<HashMap<_, _>>();

    global::get_text_map_propagator(|propagator| propagator.extract(&carrier))
}

/// Inject the current W3C trace context into an outgoing reqwest request.
pub fn inject_trace_context(
    context: &Context,
    mut request: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    let mut carrier = HashMap::new();
    global::get_text_map_propagator(|propagator| {
        propagator.inject_context(context, &mut carrier);
    });
    for (name, value) in carrier {
        request = request.header(name, value);
    }
    request
}

/// Record an error consistently on a span before propagating it to the caller.
pub fn record_error(span: &Span, error_type: &str, error: impl Display) {
    let message = error.to_string();
    span.set_attribute("error.type", error_type.to_owned());
    span.add_event(
        "exception",
        vec![
            KeyValue::new("exception.type", error_type.to_owned()),
            KeyValue::new("exception.message", message.clone()),
        ],
    );
    span.set_status(Status::error(message));
}

/// JSON event formatting with top-level `trace_id` and `span_id` fields.
///
/// The standard formatter already handles field escaping and timestamps. We
/// decorate its output from OTel's active context, which follows entered spans
/// without recursively entering tracing's dispatcher. Context IDs are
/// hexadecimal, so no additional JSON escaping is needed.
pub struct TraceJson {
    inner: format::Format<Json>,
}

impl Default for TraceJson {
    fn default() -> Self {
        Self {
            inner: format::format().json(),
        }
    }
}

impl<S, N> FormatEvent<S, N> for TraceJson
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut output = String::new();
        self.inner
            .format_event(ctx, Writer::new(&mut output), event)?;

        let context = Context::current();
        let span_context = context.span().span_context().clone();
        if span_context.is_valid() {
            add_trace_ids(
                &mut output,
                &span_context.trace_id().to_string(),
                &span_context.span_id().to_string(),
            );
        }

        writer.write_str(&output)
    }
}

fn add_trace_ids(json: &mut String, trace_id: &str, span_id: &str) {
    let Some(object_end) = json.rfind('}') else {
        return;
    };
    json.insert_str(
        object_end,
        &format!(",\"trace_id\":\"{trace_id}\",\"span_id\":\"{span_id}\""),
    );
}

#[cfg(test)]
mod tests {
    use super::{TraceJson, add_trace_ids};
    use opentelemetry::trace::{TraceContextExt, TracerProvider as _};
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use tracing_opentelemetry::OpenTelemetrySpanExt;
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::{Layer as _, SubscriberExt};

    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuffer {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBuffer {
        type Writer = SharedBuffer;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn trace_ids_are_top_level_json_fields() {
        let mut json = "{\"fields\":{\"message\":\"test\"},\"target\":\"backend\"}\n".to_owned();
        add_trace_ids(
            &mut json,
            "0123456789abcdef0123456789abcdef",
            "0123456789abcdef",
        );
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["trace_id"], "0123456789abcdef0123456789abcdef");
        assert_eq!(value["span_id"], "0123456789abcdef");
    }

    #[test]
    fn real_formatter_uses_entered_span_context() {
        let output = SharedBuffer::default();
        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let log_layer = tracing_subscriber::fmt::layer()
            .json()
            .event_format(TraceJson::default())
            .with_writer(output.clone())
            .with_filter(EnvFilter::new("info"));
        let otel_layer = tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("test"))
            .with_filter(filter_fn(super::collect_trace_telemetry))
            .boxed();
        let subscriber = tracing_subscriber::registry()
            .with(log_layer)
            .with(otel_layer);

        let (expected_trace_id, expected_span_id) =
            tracing::subscriber::with_default(subscriber, || {
                let span = tracing::info_span!("test.operation");
                let context = span.context();
                let span_context = context.span().span_context().clone();
                span.in_scope(|| {
                    tracing::info!("test message");
                });
                (
                    span_context.trace_id().to_string(),
                    span_context.span_id().to_string(),
                )
            });

        let bytes = output.0.lock().unwrap().clone();
        let line = String::from_utf8(bytes).unwrap();
        let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["trace_id"], expected_trace_id, "log: {line}");
        assert_eq!(value["span_id"], expected_span_id, "log: {line}");
        provider.shutdown().unwrap();
    }

    #[test]
    fn propagation_only_copies_w3c_headers() {
        opentelemetry::global::set_text_map_propagator(
            opentelemetry_sdk::propagation::TraceContextPropagator::new(),
        );
        let traceparent = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("authorization", "secret".parse().unwrap());
        headers.insert("traceparent", traceparent.parse().unwrap());

        let context = super::extract_trace_context(&headers);
        assert!(context.span().span_context().is_valid());
        let request =
            super::inject_trace_context(&context, reqwest::Client::new().get("http://localhost/"))
                .build()
                .unwrap();

        assert_eq!(request.headers()["traceparent"], traceparent);
        assert!(!request.headers().contains_key("authorization"));
    }
}
