//! The preview: everything a run would do, with a tick box for each item.
//! Nothing has been moved yet while it is showing.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use eframe::egui::{self, RichText};

use crate::app::group_digits;
use crate::suction::{self, Action, Approved, PlanItem};

/// Sent by the worker thread, which waits for the reply. None means Cancel.
pub struct PreviewRequest {
    pub root: PathBuf,
    pub each_subfolder: bool,
    pub items: Vec<PlanItem>,
    /// Files the filters leave out.
    pub filtered: usize,
    /// Shown in red above the list.
    pub warning: Option<String>,
    pub reply: Sender<Option<Approved>>,
}

pub struct Preview {
    request: PreviewRequest,
    ticked: Vec<bool>,
    search: String,
    /// The items that match the search.
    shown: Vec<usize>,
}

impl Preview {
    pub fn new(request: PreviewRequest) -> Self {
        let n = request.items.len();
        Self {
            request,
            ticked: vec![true; n],
            search: String::new(),
            shown: (0..n).collect(),
        }
    }

    pub fn cancel(self) {
        let _ = self.request.reply.send(None);
    }

    fn start(&self) {
        let _ = self.request.reply.send(Some(self.approved()));
    }

    fn approved(&self) -> Approved {
        let mut approved = Approved::default();
        for (item, _) in self
            .request
            .items
            .iter()
            .zip(&self.ticked)
            .filter(|(_, t)| **t)
        {
            approved.paths.insert(item.source.clone());
            if matches!(item.action, Action::RemoveDuplicate { .. }) {
                approved.removals.insert(item.source.clone());
            }
        }
        approved
    }

    fn search_changed(&mut self) {
        let wanted = self.search.trim().to_lowercase();
        let matches = |item: &PlanItem| {
            let (what, target) = describe(item, &self.request);
            let source = relative(&item.source, &self.request.root);
            [source.as_str(), what, target.as_str()]
                .iter()
                .any(|t| t.to_lowercase().contains(&wanted))
        };
        let items = self.request.items.iter().enumerate();
        self.shown = items
            .filter(|(_, i)| wanted.is_empty() || matches(i))
            .map(|(i, _)| i)
            .collect();
    }

    /// "1,240 to move · 12 duplicates to remove · …", counting ticked items.
    fn summary(&self) -> String {
        let (mut pulled, mut changed, mut duplicates, mut folders) = (0, 0, 0, 0);
        for (item, _) in self
            .request
            .items
            .iter()
            .zip(&self.ticked)
            .filter(|(_, t)| **t)
        {
            match item.action {
                Action::Pull { .. } => pulled += 1,
                Action::Change { .. } => changed += 1,
                Action::RemoveDuplicate { .. } => duplicates += 1,
                Action::RemoveFolder => folders += 1,
            }
        }
        let mut parts = vec![format!("{} file(s) to move", group_digits(pulled))];
        for (n, what) in [
            (changed, "already here to rename or sort"),
            (duplicates, "duplicate(s) to remove"),
            (folders, "empty folder(s) to remove"),
        ] {
            if n > 0 {
                parts.push(format!("{} {what}", group_digits(n)));
            }
        }
        if self.request.filtered > 0 {
            parts.push(format!(
                "{} left out by the filters",
                group_digits(self.request.filtered)
            ));
        }
        parts.join("  ·  ")
    }

    /// Draws the preview. Returns true once the user chose Start or Cancel.
    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        let mut done = false;
        ui.horizontal(|ui| {
            ui.heading("Preview");
            ui.add(egui::Label::new(suction::display(&self.request.root)).truncate());
        });
        if let Some(warning) = &self.request.warning {
            ui.colored_label(ui.visuals().error_fg_color, format!("⚠ {warning}"));
        }
        ui.label(self.summary());
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let search = egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search names, or \"duplicate\", \"folder\"…")
                .desired_width(260.0);
            if ui.add(search).changed() {
                self.search_changed();
            }
            let some = self.shown.len() < self.request.items.len();
            let (tick, untick) = if some {
                ("Tick these", "Untick these")
            } else {
                ("Tick all", "Untick all")
            };
            for (label, value) in [(tick, true), (untick, false)] {
                if ui.button(label).clicked() {
                    for &i in &self.shown {
                        self.ticked[i] = value;
                    }
                }
            }
            if some {
                ui.label(format!("{} shown", group_digits(self.shown.len())));
            }
        });
        ui.separator();

        let buttons = 34.0;
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .max_height((ui.available_height() - buttons).max(60.0))
            .show_rows(ui, height, self.shown.len(), |ui, rows| {
                for n in rows {
                    let i = self.shown[n];
                    self.row(ui, i, height);
                }
            });
        ui.separator();

        ui.horizontal(|ui| {
            let n = self.ticked.iter().filter(|t| **t).count();
            let start = egui::Button::new(
                RichText::new(format!("Start ({} ticked)", group_digits(n))).strong(),
            );
            if ui.add_enabled(n > 0, start).clicked() {
                self.start();
                done = true;
            }
            if ui
                .button("Cancel")
                .on_hover_text("Close the preview without moving anything")
                .clicked()
            {
                let _ = self.request.reply.send(None);
                done = true;
            }
            let note = "Unticked files stay where they are, and so do their folders.";
            ui.add(egui::Label::new(RichText::new(note).weak()).truncate());
        });
        done
    }

    fn row(&mut self, ui: &mut egui::Ui, i: usize, height: f32) {
        let item = &self.request.items[i];
        let (what, target) = describe(item, &self.request);
        let ticked = self.ticked[i];
        let visuals = ui.visuals();
        let color = match item.action {
            _ if !ticked => visuals.weak_text_color(),
            Action::RemoveDuplicate { .. } | Action::RemoveFolder => visuals.warn_fg_color,
            _ => visuals.text_color(),
        };
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.ticked[i], "");
            let what_width = 120.0;
            let gap = ui.spacing().item_spacing.x;
            let half = ((ui.available_width() - what_width - 2.0 * gap) / 2.0).max(50.0);
            let source = relative(&item.source, &self.request.root);
            for (width, text) in [
                (what_width, what.to_string()),
                (half, source),
                (half, target),
            ] {
                let layout = egui::Layout::left_to_right(egui::Align::Center);
                ui.allocate_ui_with_layout(egui::vec2(width, height), layout, |ui| {
                    ui.set_min_width(width);
                    ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
                });
            }
        });
    }
}

/// What happens to the item, and the text for the last column.
fn describe(item: &PlanItem, request: &PreviewRequest) -> (&'static str, String) {
    let root = &request.root;
    match &item.action {
        Action::Pull { to } => ("Move", format!("→ {}", relative(to, root))),
        Action::Change { to } if suction::is_home(root, request.each_subfolder, to) => {
            ("Rename", format!("→ {}", relative(to, root)))
        }
        Action::Change { to } => ("Sort", format!("→ {}", relative(to, root))),
        Action::RemoveDuplicate { same_as } => (
            "Remove duplicate",
            format!("same as {}", relative(same_as, root)),
        ),
        Action::RemoveFolder => ("Remove folder", "empty afterwards".into()),
    }
}

fn relative(path: &Path, root: &Path) -> String {
    suction::display(path.strip_prefix(root).unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticking_searching_and_approving() {
        let root = PathBuf::from("root");
        let item = |p: &str, action| PlanItem {
            source: root.join(p),
            action,
        };
        let items = vec![
            item(
                "a/x.jpg",
                Action::Pull {
                    to: root.join("x.jpg"),
                },
            ),
            item(
                "b/x.jpg",
                Action::RemoveDuplicate {
                    same_as: root.join("x.jpg"),
                },
            ),
            item("b", Action::RemoveFolder),
        ];
        let (reply, answer) = std::sync::mpsc::channel();
        let mut p = Preview::new(PreviewRequest {
            root: root.clone(),
            each_subfolder: false,
            items,
            filtered: 2,
            warning: None,
            reply,
        });
        assert_eq!(
            p.summary(),
            "1 file(s) to move  ·  1 duplicate(s) to remove  ·  1 empty folder(s) to remove  ·  2 left out by the filters"
        );
        p.search = "DUPL".into();
        p.search_changed();
        assert_eq!(p.shown, vec![1]);
        p.ticked[0] = false;
        p.start();
        let approved = answer.recv().unwrap().unwrap();
        assert_eq!(approved.paths.len(), 2);
        assert!(approved.removals.contains(&root.join("b/x.jpg")) && approved.removals.len() == 1);
    }
}
