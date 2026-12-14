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

//! Process-level counters and exposition for `GET /api/metrics`.
//!
//! Cardinality is deliberately bounded: routes are templates and HTTP status is
//! represented by class. Recording is cheap and scrape rendering allocates only
//! its response string. HTTP values are snapshotted together so no scrape can
//! observe a histogram count without its corresponding buckets.
//!
//! this entire file was vibecoded when I asked for evaluation of my logs/metrics/traces, please dont kill me most of the server stuff isnt

use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Route templates in exposition order; must match `http_route_template`.
const HTTP_ROUTES: [&str; 5] = [
    "/health",
    "/api/metrics",
    "/api/session",
    "/api/ws/{id}",
    "/unmatched",
];
const HTTP_STATUS_CLASSES: [&str; 6] = ["1xx", "2xx", "3xx", "4xx", "5xx", "other"];
const HTTP_DURATION_BOUNDS: [f64; 7] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.5, 1.0];
const HTTP_DURATION_LABELS: [&str; 7] = ["0.005", "0.01", "0.025", "0.05", "0.1", "0.5", "1"];
const UNMATCHED_ROUTE_INDEX: usize = 4;

/// WebSocket close reasons in exposition order; must match values in `server`.
const WS_CLOSE_REASONS: [&str; 7] = [
    "client_close",
    "stream_ended",
    "socket_error",
    "inactivity_timeout",
    "send_error",
    "broadcast_closed",
    "input_forward_error",
];
const HACKATIME_OUTCOMES: [&str; 2] = ["ok", "error"];

#[derive(Clone)]
struct HttpMetrics {
    requests_by_route: [u64; HTTP_ROUTES.len()],
    duration_microseconds_by_route: [u64; HTTP_ROUTES.len()],
    responses_by_route_and_class: [[u64; HTTP_STATUS_CLASSES.len()]; HTTP_ROUTES.len()],
    duration_buckets_by_route: [[u64; HTTP_DURATION_BOUNDS.len()]; HTTP_ROUTES.len()],
}

impl HttpMetrics {
    const fn new() -> Self {
        Self {
            requests_by_route: [0; HTTP_ROUTES.len()],
            duration_microseconds_by_route: [0; HTTP_ROUTES.len()],
            responses_by_route_and_class: [[0; HTTP_STATUS_CLASSES.len()]; HTTP_ROUTES.len()],
            duration_buckets_by_route: [[0; HTTP_DURATION_BOUNDS.len()]; HTTP_ROUTES.len()],
        }
    }
}

static HTTP_METRICS: Mutex<HttpMetrics> = Mutex::new(HttpMetrics::new());
static WS_CLOSE_COUNTS: [AtomicU64; 7] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static HACKATIME_POLL_COUNTS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

pub(crate) static SESSIONS_CREATED_TOTAL: AtomicU64 = AtomicU64::new(0);
pub(crate) static WEBSOCKET_CONNECTIONS_ACTIVE: AtomicU64 = AtomicU64::new(0);
pub(crate) static WEBSOCKET_CONNECTIONS_TOTAL: AtomicU64 = AtomicU64::new(0);
pub(crate) static WEBSOCKET_MESSAGES_IN: AtomicU64 = AtomicU64::new(0);
pub(crate) static WEBSOCKET_MESSAGES_OUT: AtomicU64 = AtomicU64::new(0);
pub(crate) static WEBSOCKET_LAGGED_MESSAGES: AtomicU64 = AtomicU64::new(0);

fn http_route_index(route: &str) -> usize {
    HTTP_ROUTES
        .iter()
        .position(|candidate| *candidate == route)
        .unwrap_or(UNMATCHED_ROUTE_INDEX)
}

fn http_status_class_index(status: u16) -> usize {
    (status / 100)
        .checked_sub(1)
        .filter(|index| *index < 5)
        .unwrap_or(5) as usize
}

/// Record one served HTTP request. `/api/metrics` is skipped by the caller so
/// Alloy's periodic polling does not add constant-duration samples.
pub(crate) fn record_http_request(route: &str, duration: Duration, status: u16) {
    let route_index = http_route_index(route);
    let class_index = http_status_class_index(status);
    let seconds = duration.as_secs_f64();
    let mut metrics = HTTP_METRICS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    metrics.requests_by_route[route_index] =
        metrics.requests_by_route[route_index].saturating_add(1);
    metrics.responses_by_route_and_class[route_index][class_index] =
        metrics.responses_by_route_and_class[route_index][class_index].saturating_add(1);
    metrics.duration_microseconds_by_route[route_index] = metrics.duration_microseconds_by_route
        [route_index]
        .saturating_add(duration.as_micros().min(u64::MAX as u128) as u64);
    for (index, bound) in HTTP_DURATION_BOUNDS.iter().enumerate() {
        if seconds <= *bound {
            metrics.duration_buckets_by_route[route_index][index] =
                metrics.duration_buckets_by_route[route_index][index].saturating_add(1);
        }
    }
}

pub(crate) fn record_websocket_close(reason: &str) {
    if let Some(index) = WS_CLOSE_REASONS
        .iter()
        .position(|candidate| *candidate == reason)
    {
        WS_CLOSE_COUNTS[index].fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn record_hackatime_poll(ok: bool) {
    HACKATIME_POLL_COUNTS[usize::from(!ok)].fetch_add(1, Ordering::Relaxed);
}

/// Render Prometheus text exposition. Live session count comes from the map;
/// HTTP counters are copied as one coherent snapshot.
pub(crate) fn render(active_sessions: usize) -> String {
    let http = HTTP_METRICS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let mut body = format!(
        "# HELP backend_sessions_created_total Total sessions created.\n# TYPE backend_sessions_created_total counter\nbackend_sessions_created_total {}\n# HELP backend_sessions_active Current sessions.\n# TYPE backend_sessions_active gauge\nbackend_sessions_active {}\n# HELP backend_websocket_connections_active Current WebSocket connections.\n# TYPE backend_websocket_connections_active gauge\nbackend_websocket_connections_active {}\n# HELP backend_websocket_connections_total Total WebSocket connections established.\n# TYPE backend_websocket_connections_total counter\nbackend_websocket_connections_total {}\n# HELP backend_websocket_messages_total WebSocket messages handled by direction.\n# TYPE backend_websocket_messages_total counter\nbackend_websocket_messages_total{{direction=\"inbound\"}} {}\nbackend_websocket_messages_total{{direction=\"outbound\"}} {}\n# HELP backend_websocket_lagged_messages_total Messages missed by lagging WebSocket broadcast receivers.\n# TYPE backend_websocket_lagged_messages_total counter\nbackend_websocket_lagged_messages_total {}\n",
        SESSIONS_CREATED_TOTAL.load(Ordering::Relaxed),
        active_sessions,
        WEBSOCKET_CONNECTIONS_ACTIVE.load(Ordering::Relaxed),
        WEBSOCKET_CONNECTIONS_TOTAL.load(Ordering::Relaxed),
        WEBSOCKET_MESSAGES_IN.load(Ordering::Relaxed),
        WEBSOCKET_MESSAGES_OUT.load(Ordering::Relaxed),
        WEBSOCKET_LAGGED_MESSAGES.load(Ordering::Relaxed),
    );

    body.push_str("# HELP backend_http_requests_total Total HTTP requests handled.\n# TYPE backend_http_requests_total counter\n");
    for (route, count) in HTTP_ROUTES.iter().zip(http.requests_by_route) {
        writeln!(
            body,
            "backend_http_requests_total{{route=\"{route}\"}} {count}"
        )
        .expect("writing metrics to a string cannot fail");
    }

    body.push_str("# HELP backend_http_responses_total HTTP responses by route and status class.\n# TYPE backend_http_responses_total counter\n");
    for (route_index, route) in HTTP_ROUTES.iter().enumerate() {
        for (class_index, class) in HTTP_STATUS_CLASSES.iter().enumerate() {
            let count = http.responses_by_route_and_class[route_index][class_index];
            writeln!(
                body,
                "backend_http_responses_total{{route=\"{route}\",status_class=\"{class}\"}} {count}"
            )
            .expect("writing metrics to a string cannot fail");
        }
    }

    body.push_str("# HELP backend_http_request_duration_seconds HTTP request duration by route.\n# TYPE backend_http_request_duration_seconds histogram\n");
    for (route_index, route) in HTTP_ROUTES.iter().enumerate() {
        for (bucket_index, bound) in HTTP_DURATION_LABELS.iter().enumerate() {
            let count = http.duration_buckets_by_route[route_index][bucket_index];
            writeln!(
                body,
                "backend_http_request_duration_seconds_bucket{{route=\"{route}\",le=\"{bound}\"}} {count}"
            )
                .expect("writing metrics to a string cannot fail");
        }
        let total = http.requests_by_route[route_index];
        let sum = http.duration_microseconds_by_route[route_index] as f64 / 1_000_000.0;
        writeln!(
            body,
            "backend_http_request_duration_seconds_bucket{{route=\"{route}\",le=\"+Inf\"}} {total}"
        )
        .expect("writing metrics to a string cannot fail");
        writeln!(
            body,
            "backend_http_request_duration_seconds_count{{route=\"{route}\"}} {total}"
        )
        .expect("writing metrics to a string cannot fail");
        writeln!(
            body,
            "backend_http_request_duration_seconds_sum{{route=\"{route}\"}} {sum:.6}"
        )
        .expect("writing metrics to a string cannot fail");
    }

    body.push_str("# HELP backend_websocket_close_total How WebSocket connections ended.\n# TYPE backend_websocket_close_total counter\n");
    for (index, reason) in WS_CLOSE_REASONS.iter().enumerate() {
        writeln!(
            body,
            "backend_websocket_close_total{{reason=\"{reason}\"}} {}",
            WS_CLOSE_COUNTS[index].load(Ordering::Relaxed)
        )
        .expect("writing metrics to a string cannot fail");
    }

    body.push_str("# HELP backend_hackatime_polls_total Hackatime stats polls by outcome.\n# TYPE backend_hackatime_polls_total counter\n");
    for (index, outcome) in HACKATIME_OUTCOMES.iter().enumerate() {
        writeln!(
            body,
            "backend_hackatime_polls_total{{outcome=\"{outcome}\"}} {}",
            HACKATIME_POLL_COUNTS[index].load(Ordering::Relaxed)
        )
        .expect("writing metrics to a string cannot fail");
    }

    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_histograms_and_statuses_are_route_aware() {
        // No middleware records metric scrapes, making this route isolated in tests.
        let route = "/api/metrics";
        let route_index = http_route_index(route);
        let before = HTTP_METRICS.lock().unwrap().clone();

        record_http_request(route, Duration::from_millis(2), 204);
        record_http_request(route, Duration::from_millis(750), 500);

        let after = HTTP_METRICS.lock().unwrap().clone();
        assert_eq!(
            after.requests_by_route[route_index],
            before.requests_by_route[route_index] + 2
        );
        assert_eq!(
            after.responses_by_route_and_class[route_index][1],
            before.responses_by_route_and_class[route_index][1] + 1
        );
        assert_eq!(
            after.responses_by_route_and_class[route_index][4],
            before.responses_by_route_and_class[route_index][4] + 1
        );
        assert_eq!(
            after.duration_microseconds_by_route[route_index],
            before.duration_microseconds_by_route[route_index] + 752_000
        );
        assert_eq!(
            after.duration_buckets_by_route[route_index][0],
            before.duration_buckets_by_route[route_index][0] + 1
        );
        assert_eq!(
            after.duration_buckets_by_route[route_index][6],
            before.duration_buckets_by_route[route_index][6] + 2
        );

        let output = render(3);
        assert!(output.contains("backend_sessions_active 3\n"));
        assert!(
            output.contains(
                "backend_http_responses_total{route=\"/api/metrics\",status_class=\"5xx\"}"
            )
        );
        assert!(
            output.contains("backend_http_request_duration_seconds_count{route=\"/api/metrics\"}")
        );
    }

    #[test]
    fn unknown_routes_and_statuses_use_bounded_labels() {
        assert_eq!(http_route_index("/not/a/real/route"), UNMATCHED_ROUTE_INDEX);
        assert_eq!(http_status_class_index(200), 1);
        assert_eq!(http_status_class_index(429), 3);
        assert_eq!(http_status_class_index(503), 4);
        assert_eq!(http_status_class_index(0), 5);
        assert_eq!(http_status_class_index(999), 5);
    }
}
