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

use crate::app::models::client_event::{ClientInput, ClientKey};
use crate::app::models::sessions::session::Session;
use crate::app::models::state::{App, AppState};
use crate::middleware::websocket::writer::WsWriter;
use color_eyre::Result;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::env;
use std::time::{Duration, Instant};

/// A session with no connected WebSocket client for this long is reaped;
/// otherwise sessions created but never visited (e.g. scan traffic hitting
/// `POST /api/session`) would render and poll Hackatime forever.
/// Overridable with `SESSION_GRACE_SECS`.
fn session_grace() -> Duration {
    env::var("SESSION_GRACE_SECS")
        .ok()
        .and_then(|secs| secs.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300))
}

impl Session {
    pub async fn run(mut self) -> Result<()> {
        // spawn an instance of a custom backend for crossterm
        let writer = WsWriter {
            tx: self.output_tx.clone(),
            buffer: Vec::new(),
        };

        let viewport = Viewport::Fixed(Rect::new(0, 0, 80, 24));
        let options = TerminalOptions { viewport };

        let backend = CrosstermBackend::new(writer);
        let mut terminal = Terminal::with_options(backend, options)?;

        // Spawn the app
        let mut app = self.app;

        let created = Instant::now();
        let grace = session_grace();
        loop {
            if app.state == AppState::Quitting {
                break;
            }
            tokio::select! {
                Some(input) = self.input_rx.recv() => {
                    if let Some(url) = app.handle_input(input) {
                        let _ = self.output_tx.send(
                            crate::app::models::sessions::session::ServerMessage::OpenUrl(url),
                        );
                    }
                }
                _ = tokio::time::sleep(tokio::time::Duration::from_millis(10)) => {
                    if created.elapsed() >= grace && self.output_tx.receiver_count() == 0 {
                        tracing::info!(
                            idle_secs = created.elapsed().as_secs(),
                            "No WebSocket client connected; reaping session"
                        );
                        break;
                    }
                    if app.state == AppState::NotReady {
                        continue;
                    }
                    app.render(&mut terminal)?;
                }
            }
        }
        Ok(())
    }
}

impl App {
    pub fn render<B: Backend>(&mut self, terminal: &mut Terminal<B>) -> Result<()> {
        if let Some(change) = self.area_change.take() {
            if let Err(err) = terminal.resize(change) {
                tracing::warn!(%err, "Couldn't resize terminal");
            };
        };
        if let Err(err) = terminal.draw(|frame| frame.render_widget(&*self, frame.area())) {
            tracing::warn!(%err, "Couldn't render terminal");
        };
        if let Err(err) = terminal.backend_mut().flush() {
            tracing::warn!(%err, "Couldn't flush terminal");
        };
        Ok(())
    }

    pub fn handle_input(&mut self, input: ClientInput) -> Option<&'static str> {
        tracing::debug!(?input, "Handling input");
        match input {
            ClientInput::Key(k) => self.handle_key(k),
            ClientInput::Resize { cols, rows } => {
                self.handle_resize(cols, rows);
                None
            }
            ClientInput::Disconnect => {
                self.quit();
                None
            }
            ClientInput::Ready => {
                self.state = AppState::Running;
                None
            }
        }
    }

    pub fn handle_key(&mut self, key: ClientKey) -> Option<&'static str> {
        tracing::debug!(?key, "Handling key");
        if self.selected_tab == crate::app::models::state::SelectedTab::Contact && self.show_gpg_key
        {
            match key {
                ClientKey::Enter | ClientKey::Escape => {
                    self.show_gpg_key = false;
                    self.gpg_key_scroll = 0;
                }
                ClientKey::ArrowDown => self.gpg_key_scroll = self.gpg_key_scroll.saturating_add(1),
                ClientKey::ArrowUp => self.gpg_key_scroll = self.gpg_key_scroll.saturating_sub(1),
                _ => {}
            }
            return None;
        }

        if self.selected_tab == crate::app::models::state::SelectedTab::Contact {
            match key {
                ClientKey::ArrowDown => {
                    self.contact_selection = self.contact_selection.saturating_add(1).min(6)
                }
                ClientKey::ArrowUp => {
                    self.contact_selection = self.contact_selection.saturating_sub(1)
                }
                ClientKey::Enter if self.contact_selection == 3 => {
                    self.show_gpg_key = true;
                    self.gpg_key_scroll = 0;
                }
                ClientKey::Enter => {
                    return match self.contact_selection {
                        0 => Some("https://hackclub.slack.com/"),
                        2 => Some("mailto:contact@lachlanb.dev"),
                        4 => Some(
                            "https://keys.openpgp.org/vks/v1/by-fingerprint/1A52C0358E162816C5B57696D638C3907CE4FAF6",
                        ),
                        5 => Some("https://github.com/lordseriouspig"),
                        6 => Some("https://github.com/lordseriouspig/lachlans-website"),
                        _ => None,
                    };
                }
                _ => {}
            }
            if matches!(
                key,
                ClientKey::ArrowUp | ClientKey::ArrowDown | ClientKey::Enter
            ) {
                return None;
            }
        }

        match key {
            ClientKey::Char('l') | ClientKey::ArrowRight => self.next_tab(),
            ClientKey::Char('h') | ClientKey::ArrowLeft => self.previous_tab(),
            ClientKey::Char('q') | ClientKey::Escape => self.quit(),
            ClientKey::ArrowUp | ClientKey::Char('k') if self.selected_tab == crate::app::models::state::SelectedTab::AboutThisSite => { self.about_site_scroll = self.about_site_scroll.clone().position(self.about_site_scroll.get_position().saturating_sub(1)); }
            ClientKey::ArrowDown | ClientKey::Char('j') if self.selected_tab == crate::app::models::state::SelectedTab::AboutThisSite => { self.about_site_scroll = self.about_site_scroll.clone().position(self.about_site_scroll.get_position().saturating_add(1)); }
            _ => {}
        }
        None
    }

    pub fn handle_resize(&mut self, cols: u16, rows: u16) {
        tracing::debug!(cols, rows, "Terminal resized");
        self.area_change = Some(Rect::new(0, 0, cols, rows));
    }

    pub fn next_tab(&mut self) {
        tracing::debug!("Next tab");
        self.selected_tab = self.selected_tab.next();
    }

    pub fn previous_tab(&mut self) {
        tracing::debug!("Previous tab");
        self.selected_tab = self.selected_tab.previous();
    }

    pub fn quit(&mut self) {
        tracing::debug!("Quitting");
        self.state = AppState::Quitting;
    }
}
