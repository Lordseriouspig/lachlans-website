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

pub mod app;
pub mod metrics;
pub mod middleware;
pub mod telemetry;
pub mod tui;

use crate::app::api_poller::spawn_poller;
use crate::app::models::api::api_state::{ApiState, SharedApiState};
use crate::app::models::api::stats::StatsConf;
use crate::app::models::sessions::manager::SessionManager;
use crate::middleware::websocket::server::start_server;
use color_eyre::Result;
use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use std::env;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::filter_fn;

#[tokio::main]
async fn main() -> Result<()> {
    #[cfg(debug_assertions)]
    dotenvy::dotenv().ok();

    color_eyre::install()?;

    // log panics
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|payload| (*payload).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_string());
        let location = info
            .location()
            .map(|location| location.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        tracing::error!(
            panic_message = %message,
            panic_location = %location,
            "Panic caught"
        );
        default_hook(info);
    }));

    global::set_text_map_propagator(opentelemetry_sdk::propagation::TraceContextPropagator::new());

    // Surface OTel export failures in the logs instead of failing silently.
    // The sdk emits them through tracing when the "internal-logs" feature is on.
    let tracer_provider = if let Ok(endpoint) = env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
        if endpoint.is_empty() {
            None
        } else {
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_endpoint(endpoint)
                .build()?;
            let provider = SdkTracerProvider::builder()
                .with_resource(
                    opentelemetry_sdk::Resource::builder()
                        .with_service_name("lachlans-website-backend")
                        .with_attribute(opentelemetry::KeyValue::new(
                            "host.name",
                            env::var("INSTANCE").unwrap_or_else(|_| "unknown".to_string()),
                        ))
                        .with_attribute(opentelemetry::KeyValue::new(
                            "service.instance.id",
                            env::var("INSTANCE").unwrap_or_else(|_| "unknown".to_string()),
                        ))
                        .with_attribute(opentelemetry::KeyValue::new(
                            "service.version",
                            env!("CARGO_PKG_VERSION"),
                        ))
                        .with_attribute(opentelemetry::KeyValue::new(
                            "deployment.environment.name",
                            env::var("APP_ENV").unwrap_or_else(|_| "unknown".to_string()),
                        ))
                        .build(),
                )
                .with_batch_exporter(exporter)
                .build();
            global::set_tracer_provider(provider.clone());
            Some(provider)
        }
    } else {
        None
    };

    use tracing_subscriber::layer::{Layer as _, SubscriberExt};
    use tracing_subscriber::util::SubscriberInitExt;

    let otel_layer = if let Some(provider) = &tracer_provider {
        // tracing_opentelemetry::layer() constructs with a NoopTracer in 0.34 —
        // it never consults the global provider — so the real tracer must be
        // passed explicitly via with_tracer, or nothing is ever exported.
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("lachlans-website-backend"))
            .with_filter(filter_fn(crate::telemetry::collect_trace_telemetry))
            .boxed()
    } else {
        tracing_opentelemetry::layer()
            .with_filter(filter_fn(crate::telemetry::collect_trace_telemetry))
            .boxed()
    };

    let log_layer = tracing_subscriber::fmt::layer()
        .json()
        .event_format(crate::telemetry::TraceJson::default())
        .with_filter(EnvFilter::from_default_env());
    tracing_subscriber::registry()
        .with(log_layer)
        .with(otel_layer)
        .try_init()?;

    tracing::info!(debug=%cfg!(debug_assertions), "Starting!");

    let api_state: SharedApiState = Arc::new(RwLock::new(ApiState::default()));
    let poller_state = api_state.clone();
    let api_client = reqwest::Client::new();

    let stats_cfg = StatsConf {
        base_url: env::var("HACKATIME_URL")
            .unwrap_or_else(|_| "https://hackatime.hackclub.com".to_string()),
        username: env::var("HACKATIME_USERNAME").ok(),
        api_key: env::var("HACKATIME_STATS_API_KEY").ok(),
    };

    let poller = tokio::spawn(spawn_poller(poller_state, api_client, stats_cfg));

    let sessions = Arc::new(RwLock::new(SessionManager::new(api_state.clone())));

    let server_result = start_server(sessions).await;

    poller.abort();
    let _ = poller.await;

    if let Some(provider) = tracer_provider
        && let Err(err) = provider.shutdown()
    {
        tracing::error!(error = ?err, "Failed to flush telemetry on shutdown");
    }

    server_result?;

    Ok(())
}
