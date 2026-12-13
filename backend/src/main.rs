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

pub mod app;
pub mod metrics;
pub mod middleware;
pub mod tui;

use color_eyre::Result;
use opentelemetry::global;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use std::env;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::Instrument;
use tracing_subscriber::EnvFilter;
use crate::app::api_poller::spawn_poller;
use crate::app::models::api::api_state::{ApiState, SharedApiState};
use crate::app::models::api::stats::StatsConf;
use crate::app::models::sessions::manager::SessionManager;
use crate::middleware::websocket::server::start_server;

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

    let tracer_provider = if let Ok(endpoint) = env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
<<<<<<< Updated upstream
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(format!("{}/v1/traces", endpoint.trim_end_matches('/')))
            .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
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
                        "deployment.environment",
                        env::var("APP_ENV").unwrap_or_else(|_| "unknown".to_string()),
                    ))
                    .build(),
            )
            .with_batch_exporter(exporter)
            .build();
        global::set_tracer_provider(provider.clone());
        Some(provider)
=======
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
                            // GIT_SHA is injected by CI as a build arg and baked
                            // in at compile time; falls back to the crate version
                            // for plain local builds.
                            "service.version",
                            match option_env!("GIT_SHA") {
                                Some(sha) if sha.len() >= 7 => {
                                    format!("{}+{}", env!("CARGO_PKG_VERSION"), &sha[..7])
                                }
                                _ => env!("CARGO_PKG_VERSION").to_string(),
                            },
                        ))
                        .with_attribute(opentelemetry::KeyValue::new(
                            "deployment.environment",
                            env::var("APP_ENV").unwrap_or_else(|_| "unknown".to_string()),
                        ))
                        .build(),
                )
                .with_batch_exporter(exporter)
                .build();
            global::set_tracer_provider(provider.clone());
            Some(provider)
        }
>>>>>>> Stashed changes
    } else {
        None
    };

    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    tracing_subscriber::registry()
        .with(EnvFilter::from_default_env())
        .with(tracing_subscriber::fmt::layer().json())
        .with(tracing_opentelemetry::layer())
        .try_init()?;

    tracing::info!(debug=%cfg!(debug_assertions), "Starting!");

    let api_state: SharedApiState =
        Arc::new(RwLock::new(ApiState::default()));
    let poller_state = api_state.clone();
    let api_client = reqwest::Client::new();

    let stats_cfg = StatsConf {
        base_url: env::var("HACKATIME_URL")
            .unwrap_or_else(|_| "https://hackatime.hackclub.com".to_string()),
        username: env::var("HACKATIME_USERNAME").ok(),
        api_key: env::var("HACKATIME_STATS_API_KEY").ok(),
    };

    let poller = tokio::spawn(
        async move {
            spawn_poller(poller_state, api_client, stats_cfg).await;
        }
            .instrument(tracing::info_span!("API Poller")),
    );

    let sessions = Arc::new(RwLock::new(
        SessionManager::new(api_state.clone()),
    ));

    let server_result = start_server(sessions).await;

    poller.abort();
    let _ = poller.await;

    if let Some(provider) = tracer_provider {
        if let Err(err) = provider.shutdown() {
            tracing::error!(error = ?err, "Failed to flush telemetry on shutdown");
        }
    }

    server_result?;

    Ok(())
}
