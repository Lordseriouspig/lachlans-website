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
use crate::app::models::client_event::{ClientInput, ClientKey, WireInput};
use crate::app::models::sessions::session::ServerMessage;
use crate::app::models::sessions::shared_sessions::SharedSessions;
use crate::metrics::{
    SESSIONS_CREATED_TOTAL, WEBSOCKET_CONNECTIONS_ACTIVE, WEBSOCKET_CONNECTIONS_TOTAL,
    WEBSOCKET_LAGGED_MESSAGES, WEBSOCKET_MESSAGES_IN, WEBSOCKET_MESSAGES_OUT, record_http_request,
    record_websocket_close,
};
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::http::header::AUTHORIZATION;
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::{
    Router,
    extract::{
        Json, Path, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use axum_governor::{GovernorConfigBuilder, GovernorLayer, Quota, extractor::SmartIp, nz};
use color_eyre::Result;
use ipnet::IpNet;
use opentelemetry::trace::{Status as OtelStatus, TraceContextExt};
use serde::Serialize;
use std::env;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::timeout;
use tracing::{Instrument, Span, info_span};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use uuid::Uuid;

#[derive(Serialize)]
struct CreateSessionResponse {
    session_id: String,
}

pub async fn req_logger(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let _peer = addr;
    let started = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let route = http_route_template(method.as_str(), &path);
    let client_ip = req
        .headers()
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_else(|| addr.ip().to_string());
    let span = tracing::info_span!(
        "http.request",
        "otel.kind" = "Server",
        method = %method,
        route,
        client_ip = tracing::field::Empty,
        status_code = tracing::field::Empty,
        duration_ms = tracing::field::Empty,
        error = tracing::field::Empty
    );
    let response = next.run(req).instrument(span.clone()).await;
    let elapsed = started.elapsed();
    let status = response.status().as_u16();
    span.record("client_ip", client_ip.as_str());
    // /api/metrics is Alloy's own scrape target; counting it would add one
    // constant-duration sample every 15s to the request metrics.
    if route != "/api/metrics" {
        record_http_request(route, elapsed, status);
    }
    span.record("status_code", status);
    span.record("duration_ms", elapsed.as_secs_f64() * 1000.0);
    span.record("error", status >= 500);
    if status >= 500 {
        span.set_status(OtelStatus::error(format!("HTTP {status} response")));
    }
    let context = span.context();
    let span_ref = context.span();
    let span_context = span_ref.span_context();
    let trace_id = span_context
        .is_valid()
        .then(|| span_context.trace_id().to_string());
    let span_id = span_context
        .is_valid()
        .then(|| span_context.span_id().to_string());
    span.in_scope(|| {
        tracing::info!(
            method = %method,
            route,
            status,
            client_ip = %client_ip,
            trace_id = trace_id.as_deref().unwrap_or(""),
            span_id = span_id.as_deref().unwrap_or(""),
            duration_ms = elapsed.as_secs_f64() * 1000.0,
            "request completed"
        );
    });
    response
}

fn http_route_template(method: &str, path: &str) -> &'static str {
    match (method, path) {
        ("GET", "/health") => "/health",
        ("GET", "/api/metrics") => "/api/metrics",
        ("POST", "/api/session") => "/api/session",
        ("GET", path) if path.starts_with("/api/ws/") => "/api/ws/{id}",
        _ => "/unmatched",
    }
}

pub async fn start_server(sessions: SharedSessions) -> Result<()> {
    let trusted_proxies: Vec<IpNet> = match env::var("APP_ENV").as_deref() {
        Ok("development") | Ok("production-development") => vec!["0.0.0.0/0".parse::<IpNet>()?],
        _ => vec!["172.20.0.0/16".parse::<IpNet>()?], // Fail secure
    };
    let cfg = GovernorConfigBuilder::default()
        .with_extractor(SmartIp::new().with_trusted_proxies(trusted_proxies))
        .expect_connect_info()
        .quota_default(Quota::requests_per_minute(nz!(10u32)))
        .finish()?;
    let api = Router::new()
        .route("/session", post(create_session))
        .route("/ws/{id}", get(ws_handler))
        .layer(GovernorLayer::new(cfg));
    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/api/metrics", get(metrics_handler))
        .nest("/api", api)
        .with_state(sessions)
        .layer(from_fn(req_logger));
    let listener = tokio::net::TcpListener::bind("0.0.0.0:4000").await?;
    tracing::info!(address = %listener.local_addr()?, "Server listening!!");

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    let graceful_rx = shutdown_rx.clone();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let mut signal_rx = graceful_rx;
        signal_rx.changed().await.ok();
    });

    let mut deadline_rx = shutdown_rx;
    let deadline = async {
        deadline_rx.changed().await.ok();
        tokio::time::sleep(DRAIN_TIMEOUT).await;
    };

    tokio::spawn(async move {
        wait_for_signal().await;
        let _ = shutdown_tx.send(true);
    });

    tokio::select! {
        result = server => result?,
        _ = deadline => {
            tracing::warn!(
                drain_secs = DRAIN_TIMEOUT.as_secs(),
                "Shutdown drain timed out; cutting remaining connections"
            );
        }
    }
    Ok(())
}

const DRAIN_TIMEOUT: Duration = Duration::from_secs(8);

async fn wait_for_signal() {
    #[cfg(unix)]
    let signal = async {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => tracing::info!(signal = "SIGINT", "Shutdown signal received"),
            _ = sigterm.recv() => tracing::info!(signal = "SIGTERM", "Shutdown signal received"),
        }
    };
    #[cfg(not(unix))]
    let signal = async {
        tokio::signal::ctrl_c().await.ok();
        tracing::info!(signal = "SIGINT", "Shutdown signal received");
    };

    signal.await;
}

async fn health_handler() -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::OK, Json(serde_json::json!({ "status": "ok" })))
}

async fn create_session(State(sessions): State<SharedSessions>) -> Json<CreateSessionResponse> {
    tracing::debug!("POST /api/session");
    SESSIONS_CREATED_TOTAL.fetch_add(1, Ordering::Relaxed);
    let shared = sessions.clone();
    let mut manager = sessions.write().await;
    let id = manager.create_session(shared);
    Json(CreateSessionResponse {
        session_id: id.to_string(),
    })
}

async fn metrics_handler(headers: HeaderMap, State(sessions): State<SharedSessions>) -> Response {
    let expected = match std::env::var("METRICS_TOKEN") {
        Ok(token) if !token.is_empty() => format!("Bearer {token}"),
        _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some(expected.as_str())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let active_sessions = sessions.read().await.len();
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        crate::metrics::render(active_sessions),
    )
        .into_response()
}

async fn ws_handler(
    Path(id): Path<String>,
    State(sessions): State<SharedSessions>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let id = match Uuid::parse_str(&id) {
        Ok(id) => id,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    tracing::debug!(id = ?id, "GET /api/ws/{id}");
    let sessions = sessions.read().await;
    let session = match sessions.get_session(&id) {
        Some(session) => session,
        None => return StatusCode::NOT_FOUND.into_response(),
    };
    let rx = session.output_tx.subscribe();
    let tx = session.input_tx.clone();

    ws.on_upgrade(move |socket| {
        handle_socket(socket, rx, tx).instrument(info_span!(
            "websocket.connection",
            session_id = %id,
            duration_ms = tracing::field::Empty,
            close_reason = tracing::field::Empty
        ))
    })
    .into_response()
}

async fn handle_socket(
    mut socket: WebSocket,
    mut rx: broadcast::Receiver<ServerMessage>,
    tx: UnboundedSender<ClientInput>,
) {
    let connection_started = Instant::now();
    WEBSOCKET_CONNECTIONS_ACTIVE.fetch_add(1, Ordering::Relaxed);
    WEBSOCKET_CONNECTIONS_TOTAL.fetch_add(1, Ordering::Relaxed);
    tracing::debug!("ws upgrade");
    let close_reason: &str;
    loop {
        tokio::select! {
            // tx to client
            result = rx.recv() => {
                match result {
                    Ok(ServerMessage::TerminalFrame(bytes)) => {
                        tracing::trace!(
                            message_length = bytes.len(),
                            direction = "outbound",
                            "WebSocket message"
                        );
                        if let Err(e) = socket.send(Message::Binary(bytes.into())).await {
                            tracing::warn!(error = %e, "Error sending client message");
                            close_reason = "send_error";
                            break;
                        }
                        WEBSOCKET_MESSAGES_OUT.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(ServerMessage::OpenUrl(url)) => {
                        let message = serde_json::json!({
                            "type": "open_url",
                            "data": { "url": url },
                        });
                        if let Err(e) = socket.send(Message::Text(message.to_string().into())).await {
                            tracing::warn!(error = %e, "Error sending open URL message");
                            close_reason = "send_error";
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        WEBSOCKET_LAGGED_MESSAGES.fetch_add(n, Ordering::Relaxed);
                        tracing::warn!(messages = n, "Broadcast receiver lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        tracing::error!("Broadcast channel closed");
                        close_reason = "broadcast_closed";
                        break;
                    }
                }
            }

            // rx from client
            res = timeout(Duration::from_secs(180), socket.recv()) => {
                match res {
                    Ok(msg) => {
                        match msg {
                            Some(Ok(Message::Text(text))) => {
                                WEBSOCKET_MESSAGES_IN.fetch_add(1, Ordering::Relaxed);
                                tracing::trace!(
                                    message_length = text.len(),
                                    direction = "inbound",
                                    kind = "text",
                                    "WebSocket message"
                                );
                                let text = text.to_string();
                                match parse_input(&text) {
                                    Some(input) => {
                                        if let Err(err) = tx.send(input) {
                                            tracing::warn!(%err, "Error forwarding client input");
                                            close_reason = "input_forward_error";
                                            break;
                                        };
                                    }

                                    None => {
                                        tracing::warn!(message_length = text.len(), "Invalid client message");
                                    }
                                }
                            }
                            Some(Ok(Message::Binary(bytes))) => {
                                WEBSOCKET_MESSAGES_IN.fetch_add(1, Ordering::Relaxed);
                                tracing::trace!(
                                    message_length = bytes.len(),
                                    direction = "inbound",
                                    kind = "binary",
                                    "WebSocket message"
                                );
                                tracing::debug!("Ignoring binary message");
                            }
                            Some(Ok(Message::Close(_))) => {
                                WEBSOCKET_MESSAGES_IN.fetch_add(1, Ordering::Relaxed);
                                tracing::trace!(
                                    direction = "inbound",
                                    kind = "close",
                                    "WebSocket message"
                                );
                                tracing::info!("Client requested close");
                                close_reason = "client_close";
                                break;
                            }
                            Some(Err(err)) => {
                                tracing::trace!(
                                    direction = "inbound",
                                    kind = "error",
                                    "WebSocket message"
                                );
                                tracing::warn!(%err, "Websocket error");
                                close_reason = "socket_error";
                                break;
                            }
                            None => {
                                tracing::trace!(
                                    direction = "inbound",
                                    kind = "none",
                                    "WebSocket message"
                                );
                                tracing::info!("Websocket stream ended");
                                close_reason = "stream_ended";
                                break;
                            }
                            _ => {
                                tracing::trace!(
                                    direction = "inbound",
                                    kind = "unknown",
                                    "WebSocket message"
                                );
                                tracing::debug!("Ignoring unknown websocket message");
                            }
                        }
                    }
                    Err(t) => {
                        tracing::info!(elapsed=%t,"Client timed out after inactivity");
                        close_reason = "inactivity_timeout";
                        break;
                    }
                }
            }
        }
    }
    Span::current().record(
        "duration_ms",
        connection_started.elapsed().as_secs_f64() * 1000.0,
    );
    Span::current().record("close_reason", close_reason);
    if matches!(
        close_reason,
        "send_error" | "broadcast_closed" | "input_forward_error" | "socket_error"
    ) {
        Span::current().set_status(OtelStatus::error(close_reason));
    }
    record_websocket_close(close_reason);
    tracing::info!(
        duration_ms = connection_started.elapsed().as_secs_f64() * 1000.0,
        close_reason,
        "WebSocket connection ended"
    );
    if let Err(err) = tx.send(ClientInput::Disconnect) {
        tracing::warn!(%err, "Error sending disconnect message");
    };
    WEBSOCKET_CONNECTIONS_ACTIVE.fetch_sub(1, Ordering::Relaxed);
}

fn parse_input(text: &String) -> Option<ClientInput> {
    let msg: WireInput = serde_json::from_str(&text).ok()?;

    match msg {
        WireInput::Key { key } => {
            let ck = match key.as_str() {
                "Enter" => ClientKey::Enter,
                "Escape" => ClientKey::Escape,
                "ArrowLeft" => ClientKey::ArrowLeft,
                "ArrowRight" => ClientKey::ArrowRight,
                "ArrowUp" => ClientKey::ArrowUp,
                "ArrowDown" => ClientKey::ArrowDown,
                "Tab" => ClientKey::Tab,
                c if c.len() == 1 => ClientKey::Char(c.chars().next().unwrap()),
                _ => return None,
            };

            Some(ClientInput::Key(ck))
        }

        WireInput::Resize { cols, rows } => Some(ClientInput::Resize { cols, rows }),
        WireInput::Ready => Some(ClientInput::Ready),
    }
}
