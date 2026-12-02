//! The in-app view of the learner's status and the sections of its saved report.

use std::{fs, path::Path};

use chrono::{DateTime, Local};
use eframe::egui::{self, RichText, Ui, ViewportCommand, ViewportId, pos2, vec2};
use serde_json::Value;

use crate::app::OverlayApp;
use crate::learner::{self, AccuracyView, LearnerLines};
use crate::theme::{self, c};
use crate::{view, widgets};

pub(crate) struct LearnerReport {
    pub focus: bool,
    status: Option<LearnerLines>,
    accuracy: AccuracyView,
    provenance: Vec<(&'static str, String)>,
    sections: Vec<Section>,
}

#[derive(Default)]
struct Section {
    title: String,
    rows: Vec<Row>,
}

enum Row {
    Text(String),
    Bullet(String),
    Indented(String),
    Table(Vec<Vec<String>>),
}

impl LearnerReport {
    pub fn read(root: &Path) -> Self {
        let status = learner::load_status(&root.join(learner::STATUS_FILE));
        let mut provenance = Vec::new();
        if let Some(s) = &status {
            let model = s.get("provenance").unwrap_or(&Value::Null);
            let last_poll = s.get("lastSuccessfulPoll").and_then(poll_time);
            provenance.push(("Last completed poll", last_poll.unwrap_or_else(|| "Not recorded yet".into())));
            for (label, value) in [
                ("Training since", model.get("trainingSince")),
                ("Labelled decisions", model.get("trainedOnDecisions")),
                ("Last tune", model.get("lastTuneDate")),
            ] {
                if let Some(value) = value.filter(|v| v.is_number() || v.as_str().is_some_and(|s| !s.is_empty())) {
                    provenance.push((label, crate::util::py_str(value)));
                }
            }
            if let Some(complete) = model.get("backfillComplete").and_then(Value::as_bool) {
                let count = model.get("backfillCount").and_then(Value::as_u64).unwrap_or_default();
                let value = if complete { format!("Complete ({count} decisions)") } else { "In progress".into() };
                provenance.push(("Historical backfill", value));
            }
        }
        Self {
            focus: false,
            accuracy: status.as_ref().map(learner::accuracy_view).unwrap_or_default(),
            status: status.as_ref().map(learner::learner_lines),
            provenance,
            sections: fs::read_to_string(root.join(learner::REPORT_FILE)).map_or_else(|_| Vec::new(), |s| sections(&s)),
        }
    }

    fn contents(&self, ui: &mut Ui) {
        if let Some(status) = &self.status {
            let colour = if status.healthy { c::ok() } else { c::warn() };
            widgets::label(ui, &status.headline, theme::bold(10.0), colour);
            if let Some(details) = &status.details {
                widgets::label(ui, details, theme::regular(9.0), c::fg_dim());
            }
            if !self.accuracy.is_empty() {
                widgets::section(ui, "Recent accuracy and drift");
                view::accuracy_table(ui, &self.accuracy);
            }
            if !self.provenance.is_empty() {
                widgets::section(ui, "Model provenance");
                for (label, value) in &self.provenance {
                    ui.horizontal_wrapped(|ui| {
                        widgets::label(ui, label, theme::bold(9.0), c::fg());
                        widgets::label(ui, value, theme::regular(9.0), c::fg_dim());
                    });
                }
            }
            widgets::section(ui, "Shared learning");
            let (line, colour) = status.team.as_ref().map_or(("Off", c::fg_dim()), |(line, problem)| {
                (line.strip_prefix("Shared learning: ").unwrap_or(line), if *problem { c::warn() } else { c::fg() })
            });
            widgets::label(ui, line, theme::regular(9.0), colour);
        } else {
            widgets::label(ui, "Learner status is unavailable", theme::bold(10.0), c::warn());
        }

        widgets::section(ui, "Saved report");
        if self.sections.is_empty() {
            widgets::label(ui, "No saved report is available yet.", theme::regular(9.0), c::fg_dim());
        }
        for (i, section) in self.sections.iter().enumerate() {
            if section.title.is_empty() {
                section.contents(ui);
                continue;
            }
            egui::CollapsingHeader::new(RichText::new(&section.title).font(theme::bold(10.0)).color(c::fg_bright()))
                .id_salt(i)
                .default_open(section.title.starts_with("Recent activity"))
                .show(ui, |ui| section.contents(ui));
        }
    }
}

fn poll_time(value: &Value) -> Option<String> {
    let at = match value {
        Value::Number(seconds) => DateTime::from_timestamp(seconds.as_f64()?.floor() as i64, 0),
        Value::String(text) => learner::parse_iso(text),
        _ => None,
    }?;
    Some(at.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
}

impl Section {
    fn contents(&self, ui: &mut Ui) {
        for (i, row) in self.rows.iter().enumerate() {
            match row {
                Row::Text(text) => {
                    widgets::label(ui, text, theme::regular(9.0), c::fg());
                }
                Row::Bullet(text) => {
                    widgets::label(ui, &format!("•  {text}"), theme::regular(9.0), c::fg());
                }
                Row::Indented(text) => {
                    ui.indent(i, |ui| widgets::label(ui, text, theme::regular(9.0), c::fg_dim()));
                }
                Row::Table(rows) => {
                    let columns = rows.first().map_or(1, Vec::len);
                    let width = (ui.available_width() / columns as f32 - 8.0).max(32.0);
                    egui::Grid::new(i).striped(true).show(ui, |ui| {
                        for (i, row) in rows.iter().enumerate() {
                            let font = if i == 0 { theme::bold(9.0) } else { theme::regular(9.0) };
                            for cell in row {
                                let label =
                                    egui::Label::new(RichText::new(cell).font(font.clone()).color(c::fg())).wrap();
                                ui.add_sized([width, 0.0], label);
                            }
                            ui.end_row();
                        }
                    });
                }
            }
        }
    }
}

fn sections(markdown: &str) -> Vec<Section> {
    let mut sections = vec![Section::default()];
    for raw in markdown.lines() {
        let line = raw.trim();
        let current = sections.last_mut().expect("starts with one section");
        if let Some(heading) = line.strip_prefix("## ").or_else(|| line.strip_prefix("### ")) {
            sections.push(Section { title: plain(heading), rows: Vec::new() });
        } else if line.is_empty() || line.starts_with("# ") {
            continue;
        } else if let Some(cells) = table_cells(line) {
            if cells.iter().all(|cell| cell.contains('-') && cell.chars().all(|c| matches!(c, '-' | ':'))) {
                continue;
            }
            match current.rows.last_mut() {
                Some(Row::Table(rows)) if rows[0].len() == cells.len() => rows.push(cells),
                _ => current.rows.push(Row::Table(vec![cells])),
            }
        } else {
            let row = if raw.starts_with("  ") {
                Row::Indented(plain(line.strip_prefix("- ").unwrap_or(line)))
            } else if let Some(item) = line.strip_prefix("- ") {
                Row::Bullet(plain(item))
            } else {
                Row::Text(plain(line))
            };
            current.rows.push(row);
        }
    }
    sections.retain(|section| !section.rows.is_empty());
    sections
}

/// Decode the report writer's escaping without interpreting links or HTML.
fn plain(text: &str) -> String {
    let text = text.strip_prefix('_').and_then(|s| s.strip_suffix('_')).unwrap_or(text);
    let mut chars = text.chars().peekable();
    let mut out = String::with_capacity(text.len());
    let mut code = false;
    while let Some(c) = chars.next() {
        match c {
            '`' => code = !code,
            '\\' if !code && chars.peek().is_some_and(char::is_ascii_punctuation) => {
                out.extend(chars.next());
            }
            '*' if !code && chars.peek() == Some(&'*') => {
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

fn table_cells(line: &str) -> Option<Vec<String>> {
    let contents = line.strip_prefix('|')?.strip_suffix('|')?;
    let mut chars = contents.chars().peekable();
    let mut cells = Vec::new();
    let mut cell = String::new();
    while let Some(c) = chars.next() {
        match c {
            '|' => {
                cells.push(plain(cell.trim()));
                cell.clear();
            }
            '\\' => {
                cell.push(c);
                cell.extend(chars.next());
            }
            _ => cell.push(c),
        }
    }
    cells.push(plain(cell.trim()));
    Some(cells)
}

impl OverlayApp<'_> {
    pub(crate) fn learner_report_window(&mut self, ctx: &egui::Context) {
        let Some(report) = &mut self.learner_report else { return };
        let id = ViewportId::from_hash_of("learner-report");
        let (sw, sh) = self.svc.platform.screen_size();
        let ppp = self.ppp;
        let builder = crate::app_icon::viewport()
            .with_title("Jira Overlay — Learner Report")
            .with_inner_size([560.0, 620.0])
            .with_min_inner_size([440.0, 380.0])
            .with_position(pos2((sw as f32 / ppp / 2.0 - 280.0).max(20.0), (sh as f32 / ppp / 2.0 - 310.0).max(20.0)));
        if std::mem::take(&mut report.focus) {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        let (close, refresh) = ctx.show_viewport_immediate(id, builder, |ui, _| {
            let mut refresh = false;
            egui::Frame::new().fill(c::bg()).inner_margin(egui::Margin::symmetric(18, 16)).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                ui.horizontal(|ui| {
                    widgets::label(ui, "LEARNER REPORT", theme::title(), c::accent());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        refresh = widgets::flat_button(
                            ui,
                            "Refresh",
                            theme::bold(9.0),
                            (c::fg(), c::input(), c::chip()),
                            None,
                            true,
                        )
                        .clicked();
                    });
                });
                widgets::divider(ui, 8.0, 8.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| report.contents(ui));
            });
            let close = ui.ctx().input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
            (close, refresh)
        });
        if close {
            self.learner_report = None;
        } else if refresh {
            self.learner_report = Some(LearnerReport::read(&self.root));
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_poll_is_shown_as_local_date_and_time() {
        let epoch = serde_json::json!(1_796_225_799.125);
        let iso = serde_json::json!("2026-12-02T15:36:39Z");
        let expected = DateTime::from_timestamp(1_796_225_799, 0).unwrap().with_timezone(&Local);
        assert_eq!(poll_time(&epoch), Some(expected.format("%Y-%m-%d %H:%M:%S").to_string()));
        assert_eq!(poll_time(&iso), poll_time(&epoch));
        assert_eq!(poll_time(&Value::Null), None);
    }

    #[test]
    fn saved_sections_render_as_text_bullets_and_tables() {
        let report = sections(concat!(
            "# Triage learner\n_Updated today_\n## Recent activity\n",
            "- `DEMO-1` **Escalated**\n  Literal \\* and \\|\n",
            "### Accuracy by route\n| Route | Accuracy |\n|---|---:|\n| A \\| B | 50% |\n"
        ));
        assert!(matches!(&report[0].rows[0], Row::Text(s) if s == "Updated today"));
        assert_eq!(report[1].title, "Recent activity");
        assert!(matches!(&report[1].rows[0], Row::Bullet(s) if s == "DEMO-1 Escalated"));
        assert!(matches!(&report[1].rows[1], Row::Indented(s) if s == "Literal * and |"));
        assert!(matches!(&report[2].rows[0], Row::Table(rows) if rows[1] == ["A | B", "50%"]));
    }
}
