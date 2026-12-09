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

use crate::tui::themes::catppuccin::{
    ACTIVE_BORDER, BODY_TEXT, HEADING_TEXT, SURFACE_ELEMENT_0, to_ratatui,
};
use crate::tui::ui::components::{border_paragraph, default_block, default_heading, default_inner};
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};

pub fn render(
    border: Block<'static>,
    area: Rect,
    buf: &mut Buffer,
    show_gpg_key: bool,
    gpg_key_scroll: u16,
    contact_selection: u8,
) {
    // Strings
    let title = r#"   _____            _             _
  / ____|          | |           | |
 | |     ___  _ __ | |_ __ _  ___| |_
 | |    / _ \| '_ \| __/ _` |/ __| __|
 | |___| (_) | | | | || (_| | (__| |_
  \_____\___/|_| |_|\__\__,_|\___|\__|

                                      "#;
    let intro = vec![Line::from(
        "If you need to contact me, feel free to use any of the below methods.",
    )];
    let contacts = [
        vec![
            Line::from("HACK CLUB SLACK"),
            Line::from("@lachlanb").style(Style::default().add_modifier(Modifier::BOLD)),
            Line::from("My member ID is U096NGLTF4K if you need it for some reason"),
        ],
        vec![
            Line::from("MATRIX"),
            Line::from("Coming soon").style(Style::default().add_modifier(Modifier::BOLD)),
            Line::from("remind me to finish getting that matrix homeserver going"),
        ],
        vec![
            Line::from("EMAIL"),
            Line::from("contact@lachlanb.dev").style(Style::default().add_modifier(Modifier::BOLD)),
        ],
        vec![
            Line::from("GPG KEY"),
            Line::from("Press enter to view the key")
                .style(Style::default().add_modifier(Modifier::BOLD)),
            Line::from("Good luck copying it"),
            Line::from(
                "https://keys.openpgp.org/vks/v1/by-fingerprint/1A52C0358E162816C5B57696D638C3907CE4FAF6",
            ),
        ],
        vec![
            Line::from("GITHUB"),
            Line::from("github.com/lordseriouspig")
                .style(Style::default().add_modifier(Modifier::BOLD)),
            Line::from(
                "This website is open source at: github.com/lordseriouspig/lachlans-website",
            ),
        ],
    ];
    let note = vec![Line::from(
        "The best way to contact me is probably through Slack if you are in Hack Club, else by my email. I don't know how reliably I check my matrix lol.",
    )];

    // Layout
    let (border, inner_area) = default_inner(border, area);
    border.render(area, buf);
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(20),
            Constraint::Percentage(60),
            Constraint::Percentage(20),
        ])
        .split(inner_area);
    let content = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Length(3),
            Constraint::Length(18),
            Constraint::Length(4),
            Constraint::Min(0),
        ])
        .split(columns[1]);
    let card_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(6); 3])
        .split(content[2]);
    let first_row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(card_rows[0]);
    let second_row = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(card_rows[1]);

    // Content
    let block = default_block();
    default_heading(title, block.clone()).render(content[0], buf);
    Paragraph::new(intro)
        .block(block.clone())
        .wrap(Wrap { trim: true })
        .render(content[1], buf);
    for (index, (contact, card_area)) in contacts[..2].iter().zip(first_row.iter()).enumerate() {
        render_contact_card(
            contact,
            *card_area,
            buf,
            block.clone(),
            (index as u8 == contact_selection).then_some(0),
        );
    }
    for (index, (contact, card_area)) in contacts[2..4].iter().zip(second_row.iter()).enumerate() {
        render_contact_card(
            contact,
            *card_area,
            buf,
            block.clone(),
            match index as u8 + 2 {
                2 if contact_selection == 2 => Some(0),
                3 if contact_selection == 3 => Some(0),
                3 if contact_selection == 4 => Some(3),
                _ => None,
            },
        );
    }
    render_contact_card(
        &contacts[4],
        card_rows[2],
        buf,
        block.clone(),
        match contact_selection {
            5 => Some(0),
            6 => Some(2),
            _ => None,
        },
    );
    Paragraph::new(note)
        .block(block)
        .style(Style::default().add_modifier(Modifier::DIM))
        .wrap(Wrap { trim: true })
        .render(content[3], buf);

    if show_gpg_key {
        let key_content = format!(
            "Fingerprint: 1A52 C035 8E16 2816 C5B5 7696 D638 C390 7CE4 FAF6\n\n{}",
            include_str!("gpg_public_key.asc")
        );
        let width = (key_content.lines().map(str::len).max().unwrap_or(0) as u16 + 4)
            .min(inner_area.width.saturating_sub(2))
            .max(1);
        let height = (key_content.lines().count() as u16 + 2)
            .min(inner_area.height.saturating_sub(2))
            .max(1);
        let popup = Rect::new(
            inner_area.x + inner_area.width.saturating_sub(width) / 2,
            inner_area.y + inner_area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        Clear.render(popup, buf);
        Paragraph::new(key_content)
            .alignment(Alignment::Center)
            .style(
                Style::default()
                    .fg(to_ratatui(BODY_TEXT))
                    .bg(to_ratatui(SURFACE_ELEMENT_0)),
            )
            .block(
                Block::bordered()
                    .title("GPG Public Key")
                    .title_alignment(Alignment::Center)
                    .title_style(
                        Style::default()
                            .fg(to_ratatui(HEADING_TEXT))
                            .bg(to_ratatui(SURFACE_ELEMENT_0))
                            .add_modifier(Modifier::BOLD),
                    )
                    .border_style(
                        Style::default()
                            .fg(to_ratatui(ACTIVE_BORDER))
                            .bg(to_ratatui(SURFACE_ELEMENT_0)),
                    ),
            )
            .scroll((gpg_key_scroll, 0))
            .wrap(Wrap { trim: false })
            .render(popup, buf);
    }
}

fn render_contact_card(
    lines: &[Line<'_>],
    area: Rect,
    buf: &mut Buffer,
    block: Block<'static>,
    selected_line: Option<usize>,
) {
    let mut lines = lines.to_vec();
    if let Some(line) = selected_line.and_then(|index| lines.get_mut(index)) {
        *line = line
            .clone()
            .style(Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD));
    }
    border_paragraph(lines, block).render(area, buf);
}
