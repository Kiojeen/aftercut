use std::slice;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use aftercut::check::Verdict;
use aftercut::cut::{Cut, find_cuts};
use aftercut::scan::Report;
use anyhow::{Result, anyhow};
use eframe::egui::text::{ByteIndex, LayoutJob, LayoutSection};
use eframe::egui::{self, Color32, FontSelection, Galley, RichText, WidgetText};

use crate::bidi;

type Job<T> = Option<Receiver<Result<T>>>;

struct App {
    cuts: Vec<Cut>,
    chosen: usize,
    loading: Job<Vec<Cut>>,
    scanning: Job<Report>,
    report: Option<Report>,
    error: Option<String>,
}

fn start<T: Send + 'static>(ctx: &egui::Context, work: impl FnOnce() -> Result<T> + Send + 'static) -> Job<T> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    Some(rx)
}

fn poll<T>(job: &mut Job<T>, error: &mut Option<String>) -> Option<T> {
    let result = job.as_ref()?.try_recv().ok()?;
    *job = None;
    result.map_err(|e| *error = Some(format!("{e:#}"))).ok()
}

pub fn run() -> Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([760.0, 560.0]).with_app_id("aftercut").with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "aftercut",
        options,
        Box::new(|cc| {
            Ok(Box::new(App {
                cuts: vec![],
                chosen: 0,
                loading: start(&cc.egui_ctx, find_cuts),
                scanning: None,
                report: None,
                error: None,
            }))
        }),
    )
    .map_err(|e| anyhow!("cannot open a window: {e}"))
}

impl App {
    fn scan(&mut self, ctx: &egui::Context) {
        let Some(cut) = self.cuts.get(self.chosen).cloned() else { return };
        self.report = None;
        self.error = None;
        self.scanning = start(ctx, move || crate::scan_cut(&cut));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if let Some(cuts) = poll(&mut self.loading, &mut self.error) {
            self.cuts = cuts;
            self.scan(ui.ctx());
        }
        if let Some(report) = poll(&mut self.scanning, &mut self.error) {
            self.report = Some(report);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("What did the power cut break?");
            ui.add_space(8.0);
            if self.loading.is_some() {
                ui.spinner();
                return;
            }
            if let Some(e) = &self.error {
                label(ui, RichText::new(e).color(ui.visuals().error_fg_color));
            }
            if self.cuts.is_empty() {
                ui.label("No power cuts or crashes in the journal.");
                return;
            }
            let busy = self.scanning.is_some();
            ui.horizontal(|ui| {
                let label = |c: &Cut| crate::show_time(c.last_seen);
                let before = self.chosen;
                egui::ComboBox::from_id_salt("cut").selected_text(label(&self.cuts[self.chosen])).show_ui(ui, |ui| {
                    for (n, c) in self.cuts.iter().enumerate() {
                        ui.selectable_value(&mut self.chosen, n, label(c));
                    }
                });
                if before != self.chosen {
                    self.report = None;
                }
                if ui.add_enabled(!busy, egui::Button::new("Check my files")).clicked() {
                    self.scan(ui.ctx());
                }
                if busy {
                    ui.spinner();
                }
            });
            ui.add_space(8.0);
            if let Some(r) = &self.report {
                show(ui, r);
            }
        });
    }
}

fn show(ui: &mut egui::Ui, r: &Report) {
    let damaged = r.damaged();
    let summary = if damaged == 0 { "No damaged files found".to_string() } else { format!("{damaged} damaged") };
    ui.label(RichText::new(summary).size(18.0).strong());
    ui.label(format!("{} suspect, {} intact, {} could not be judged", r.findings.len() - damaged, r.intact, r.unknown.len()));
    ui.separator();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for f in &r.findings {
            let (color, why) = match &f.verdict {
                Verdict::Damaged(w) => (ui.visuals().error_fg_color, w),
                Verdict::Suspect(w) => (Color32::from_rgb(200, 140, 0), w),
                _ => continue,
            };
            label(ui, RichText::new(why).color(color));
            label(ui, RichText::new(f.path.display().to_string()).monospace());
            label(ui, RichText::new(&f.advice).weak());
            ui.add_space(10.0);
        }
    });
}

/// A label for text that may contain file names, which can be in Arabic.
fn label(ui: &mut egui::Ui, text: RichText) {
    let label = if bidi::needed(text.text()) { egui::Label::new(in_reading_order(ui, text)) } else { egui::Label::new(text) };
    ui.add(label.wrap());
}

fn in_reading_order(ui: &egui::Ui, text: RichText) -> Arc<Galley> {
    let real = WidgetText::from(text).into_layout_job(ui.style(), FontSelection::Default, ui.text_valign());
    let format = &real.sections[0].format;
    let lay_out = |lines: &[Vec<String>]| {
        let mut job = LayoutJob::default();
        for (n, line) in lines.iter().enumerate() {
            // Not `job.append`, which would merge the pieces again.
            for piece in (n > 0).then_some("\n").into_iter().chain(line.iter().map(String::as_str)) {
                let start = ByteIndex(job.text.len());
                job.text += piece;
                job.sections.push(LayoutSection { leading_space: 0.0, byte_range: start..ByteIndex(job.text.len()), format: format.clone() });
            }
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let width = ui.available_width();
    let mut lines = Vec::new();
    let mut real_ends = Vec::new();
    for paragraph in real.text.split('\n') {
        lines.extend(bidi::lines(paragraph, |line| lay_out(slice::from_ref(line)).size().x <= width));
        real_ends.push(lines.len());
    }
    let mut galley = lay_out(&lines);
    // Copying a selected path and screen readers take the text from here, so it has to be the real one.
    let shown = Arc::make_mut(&mut galley);
    for (n, row) in shown.rows.iter_mut().enumerate() {
        row.ends_with_newline &= real_ends.contains(&(n + 1));
    }
    shown.job = real;
    galley
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_copied_from_the_window_is_the_real_one() {
        egui::__run_test_ui(|ui| {
            ui.set_max_width(120.0);
            for path in ["/home/me/التنزيلات/فاتورة رقم 55 (نسخة).pdf", "/home/me/سطر أول\nسطر ثان.txt"] {
                let shown = in_reading_order(ui, RichText::new(path));
                assert_eq!(shown.text(), path);
                assert!(shown.rows.len() > 1 && shown.size().x <= 120.0);
                assert_eq!(shown.rows.iter().filter(|r| r.ends_with_newline).count(), path.matches('\n').count());
            }
        });
    }
}
