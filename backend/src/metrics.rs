/*
 * Copyright (C) 2026 Lachlan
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

//! Process-level counters and the exposition for `GET /api/metrics`.
//!
//! Counters are plain atomics instead of a metrics crate so the scrape
//! endpoint stays allocation-free and dependency-light.
//!
//! this entire file was vibecoded when I asked for evaluation of my logs/metrics/traces, please dont kill me most of the server stuff isnt

use std::sync::atomic::{AtomicU64, Ordering};

/// Route templates in exposition order; must match the literals returned by
/// `http_route_template` in `middleware::websocket::server`.
const HTTP_ROUTES: [&str; 5] = [
    "/health",
    "/api/metrics",
    "/api/session",
    "/api/ws/{id}",
    "/unmatched",
];

/// WebSocket close reasons in exposition order; must match the `close_reason`
/// values set in `middleware::websocket::server`.
const WS_CLOSE_REASONS: [&str; 7] = [
    "client_close",
    "stream_ended",
    "socket_error",
    "inactivity_timeout",
    "send_error",
    "broadcast_closed",
    "input_forward_error",
];

/// Hackatime poll outcomes in exposition order.
const HACKATIME_OUTCOMES: [&str; 2] = ["ok", "error"];

static HTTP_REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);
static HTTP_REQUEST_DURATION_MICROSECONDS_TOTAL: AtomicU64 = AtomicU64::new(0);
static HTTP_RESPONSES: [AtomicU64; 6] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static HTTP_DURATION_BUCKETS: [AtomicU64; 7] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static HTTP_REQUESTS_BY_ROUTE: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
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

// Counters read directly by `middleware::websocket::server`.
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
        .unwrap_or(4)
}

/// Record one served HTTP request. Not called for the `/api/metrics` scrape
/// itself so Alloy's periodic polling does not add constant-duration samples
/// to the request metrics.
pub(crate) fn record_http_request(route: &str, duration: std::time::Duration, status: u16) {
    HTTP_REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
    HTTP_REQUEST_DURATION_MICROSECONDS_TOTAL
        .fetch_add(duration.as_micros() as u64, Ordering::Relaxed);

    let response_class = (status / 100).saturating_sub(1).min(5) as usize;
    HTTP_RESPONSES[response_class].fetch_add(1, Ordering::Relaxed);

    let seconds = duration.as_secs_f64();
    for (i, bound) in [0.005, 0.01, 0.025, 0.05, 0.1, 0.5, 1.0]
        .iter()
        .enumerate()
        .rev()
    {
        if seconds <= *bound {
            HTTP_DURATION_BUCKETS[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    HTTP_REQUESTS_BY_ROUTE[http_route_index(route)].fetch_add(1, Ordering::Relaxed);
}

/// Record why a WebSocket connection ended.
pub(crate) fn record_websocket_close(reason: &str) {
    if let Some(i) = WS_CLOSE_REASONS
        .iter()
        .position(|candidate| *candidate == reason)
    {
        WS_CLOSE_COUNTS[i].fetch_add(1, Ordering::Relaxed);
    }
}

/// Record the outcome of one Hackatime stats poll.
pub(crate) fn record_hackatime_poll(ok: bool) {
    HACKATIME_POLL_COUNTS[usize::from(!ok)].fetch_add(1, Ordering::Relaxed);
}

/// Render the Prometheus text exposition. `active_sessions` comes from the
/// live session map; everything else is maintained by the `record_*`
/// functions and the WebSocket handlers.
pub(crate) fn render(active_sessions: usize) -> String {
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
    for (i, route) in HTTP_ROUTES.iter().enumerate() {
        body.push_str(&format!(
            "backend_http_requests_total{{route=\"{route}\"}} {}\n",
            HTTP_REQUESTS_BY_ROUTE[i].load(Ordering::Relaxed)
        ));
    }

    body.push_str("# HELP backend_http_responses_total HTTP responses by status class.\n# TYPE backend_http_responses_total counter\n");
    for (i, class) in ["1xx", "2xx", "3xx", "4xx", "5xx", "other"].iter().enumerate() {
        body.push_str(&format!(
            "backend_http_responses_total{{status_class=\"{class}\"}} {}\n",
            HTTP_RESPONSES[i].load(Ordering::Relaxed)
        ));
    }

    body.push_str("# HELP backend_http_request_duration_seconds HTTP request duration.\n# TYPE backend_http_request_duration_seconds histogram\n");
    for (i, bound) in ["0.005", "0.01", "0.025", "0.05", "0.1", "0.5", "1"]
        .iter()
        .enumerate()
    {
        body.push_str(&format!(
            "backend_http_request_duration_seconds_bucket{{le=\"{bound}\"}} {}\n",
            HTTP_DURATION_BUCKETS[i].load(Ordering::Relaxed)
        ));
    }
    let total = HTTP_REQUESTS_TOTAL.load(Ordering::Relaxed);
    body.push_str(&format!(
        "backend_http_request_duration_seconds_bucket{{le=\"+Inf\"}} {total}\nbackend_http_request_duration_seconds_count {total}\nbackend_http_request_duration_seconds_sum {:.6}\n",
        HTTP_REQUEST_DURATION_MICROSECONDS_TOTAL.load(Ordering::Relaxed) as f64 / 1_000_000.0
    ));

    body.push_str("# HELP backend_websocket_close_total How WebSocket connections ended.\n# TYPE backend_websocket_close_total counter\n");
    for (i, reason) in WS_CLOSE_REASONS.iter().enumerate() {
        body.push_str(&format!(
            "backend_websocket_close_total{{reason=\"{reason}\"}} {}\n",
            WS_CLOSE_COUNTS[i].load(Ordering::Relaxed)
        ));
    }

    body.push_str("# HELP backend_hackatime_polls_total Hackatime stats polls by outcome.\n# TYPE backend_hackatime_polls_total counter\n");
    for (i, outcome) in HACKATIME_OUTCOMES.iter().enumerate() {
        body.push_str(&format!(
            "backend_hackatime_polls_total{{outcome=\"{outcome}\"}} {}\n",
            HACKATIME_POLL_COUNTS[i].load(Ordering::Relaxed)
        ));
    }

    body
}
