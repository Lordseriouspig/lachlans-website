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
use crate::app::models::api::api_state::SharedApiState;
use crate::app::models::api::stats::{StatsConf, StatsResp};
use crate::metrics::record_hackatime_poll;
use color_eyre::Result;
use color_eyre::eyre::eyre;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{Instrument, info_span};
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub async fn spawn_poller(state: SharedApiState, client: reqwest::Client, stats_cfg: StatsConf) {
    tracing::info!("Starting API Poller");
    let stats_cfg = Arc::new(stats_cfg);
    let mut interval = tokio::time::interval(Duration::from_secs(300));

    loop {
        interval.tick().await;
        let poll = info_span!("hackatime.poll", "peer.service" = "hackatime");
        let result = async {
            let data = fetch_stats(&client, stats_cfg.clone()).await?;

            let mut s = state.write().await;
            s.stats = Some(data);
            s.last_updated = Some(Instant::now());

            Ok::<(), color_eyre::Report>(())
        }
        .instrument(poll.clone())
        .await;
        if let Err(e) = &result {
            poll.set_status(opentelemetry::trace::Status::error("Hackatime poll failed"));
            record_hackatime_poll(false);
            tracing::warn!(parent: &poll, error=?e, "Error fetching stats");
        } else {
            record_hackatime_poll(true);
            tracing::debug!(parent: &poll, "Hackatime poll completed");
        }
    }
}

async fn fetch_stats(client: &reqwest::Client, cfg: Arc<StatsConf>) -> Result<StatsResp> {
    let username = match &cfg.username {
        Some(u) => u,
        None => return Err(eyre!("No username provided")),
    };
    let url = format!("{}/api/v1/users/{}/stats", cfg.base_url, username);
    let mut req = client.get(url);
    if let Some(api_key) = &cfg.api_key {
        req = req.header("Authorization", format!("Bearer {}", api_key));
    } else {
        tracing::debug!("No Hackatime API key provided");
    };
    let request_span = info_span!(
        "hackatime.http.request",
        "otel.kind" = "Client",
        method = "GET",
        "peer.service" = "hackatime",
        status_code = tracing::field::Empty
    );
    let res = req.send().instrument(request_span.clone()).await?;
    let status = res.status().as_u16();
    request_span.record("status_code", status);
    if status >= 500 {
        request_span.set_status(opentelemetry::trace::Status::error(format!(
            "HTTP {status}"
        )));
    }
    let res = res.error_for_status()?;
    Ok(res.json::<StatsResp>().await?)
}
