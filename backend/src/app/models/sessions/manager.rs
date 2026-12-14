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
use crate::app::models::sessions::session::{Session, SessionHandle};
use crate::app::models::sessions::shared_sessions::SharedSessions;
use crate::telemetry::record_error;
use std::collections::HashMap;
use tracing::Instrument;
use uuid::Uuid;

pub struct SessionManager {
    sessions: HashMap<Uuid, SessionHandle>,
    api_state: SharedApiState,
}

impl SessionManager {
    pub fn new(api_state: SharedApiState) -> Self {
        Self {
            sessions: HashMap::new(),
            api_state,
        }
    }

    pub fn create_session(&mut self, shared: SharedSessions) -> Uuid {
        let id = Uuid::new_v4();
        let (session, handle) = Session::new(id, self.api_state.clone());

        tracing::info!(%id, "Creating session");
        self.sessions.insert(id, handle);

        tokio::spawn(
            async move {
                if let Err(err) = session.run().await {
                    record_error(&tracing::Span::current(), "session.run", &err);
                    tracing::error!(%err, "Session exited with error")
                };
                tracing::info!("Destroying session");

                let mut sessions = shared.write().await;
                sessions.destroy_session(&id);
            }
            .instrument(tracing::info_span!(
                "session",
                "otel.kind" = "internal",
                "session.id" = %id
            )),
        );

        id
    }

    pub fn get_session(&self, id: &Uuid) -> Option<&SessionHandle> {
        self.sessions.get(id)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn destroy_session(&mut self, id: &Uuid) {
        self.sessions.remove(id);
    }
}
