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
use crate::app::models::api::api_state::SharedApiState;
use crate::app::models::api::stats::{StatsConf, StatsResp};
use crate::metrics::record_hackatime_poll;
use crate::telemetry::{inject_trace_context, record_error};
use color_eyre::Result;
use color_eyre::eyre::eyre;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{Instrument, info_span};

const POLL_INTERVAL: Duration = Duration::from_secs(300);

pub async fn spawn_poller(state: SharedApiState, client: reqwest::Client, stats_cfg: StatsConf) {
    tracing::info!("Starting API Poller");
    let stats_cfg = Arc::new(stats_cfg);
    let mut interval = tokio::time::interval(POLL_INTERVAL);

    loop {
        interval.tick().await;
        let poll = info_span!(
            parent: None,
            "hackatime.stats.poll",
            "otel.kind" = "internal",
            "peer.service" = "hackatime",
            poll_interval_seconds = POLL_INTERVAL.as_secs(),
            "error.type" = tracing::field::Empty
        );
        let result = async {
            let data = fetch_stats(&client, stats_cfg.clone()).await?;

            let mut state = state.write().await;
            state.stats = Some(data);
            state.last_updated = Some(Instant::now());

            Ok::<(), color_eyre::Report>(())
        }
        .instrument(poll.clone())
        .await;
        if let Err(error) = &result {
            record_error(&poll, "hackatime.poll", error);
            record_hackatime_poll(false);
            poll.in_scope(|| {
                tracing::warn!(error = ?error, "Error fetching stats");
            });
        } else {
            record_hackatime_poll(true);
            poll.in_scope(|| {
                tracing::debug!("Hackatime poll completed");
            });
        }
    }
}

async fn fetch_stats(client: &reqwest::Client, cfg: Arc<StatsConf>) -> Result<StatsResp> {
    let username = match &cfg.username {
        Some(username) => username,
        None => return Err(eyre!("No username provided")),
    };
    let url = reqwest::Url::parse(&format!("{}/api/v1/users/{}/stats", cfg.base_url, username))?;
    let mut request = client.get(url.clone());
    if let Some(api_key) = &cfg.api_key {
        request = request.header("Authorization", format!("Bearer {api_key}"));
    } else {
        tracing::debug!("No Hackatime API key provided");
    };

    let request_span = info_span!(
        "GET hackatime",
        "otel.kind" = "client",
        "http.request.method" = "GET",
        "url.template" = "/api/v1/users/{username}/stats",
        "url.full" = %url,
        "server.address" = url.host_str().unwrap_or("unknown"),
        "peer.service" = "hackatime",
        "http.response.status_code" = tracing::field::Empty,
        "error.type" = tracing::field::Empty,
        duration_ms = tracing::field::Empty
    );
    let request = inject_trace_context(&request_span.context(), request);
    let fetch_started = Instant::now();
    let result = async {
        let response = request.send().await?;
        let status = response.status().as_u16();
        request_span.record("http.response.status_code", status);

        let response = response.error_for_status()?;
        response.json::<StatsResp>().await
    }
    .instrument(request_span.clone())
    .await;

    request_span.record(
        "duration_ms",
        fetch_started.elapsed().as_secs_f64() * 1000.0,
    );
    if let Err(error) = &result {
        record_error(&request_span, &reqwest_error_type(error), error);
    }

    Ok(result?)
}

fn reqwest_error_type(error: &reqwest::Error) -> String {
    if let Some(status) = error.status() {
        status.as_u16().to_string()
    } else if error.is_timeout() {
        "timeout".to_owned()
    } else if error.is_connect() {
        "connection".to_owned()
    } else if error.is_decode() {
        "response_decode".to_owned()
    } else {
        "request".to_owned()
    }
}

use tracing_opentelemetry::OpenTelemetrySpanExt;
