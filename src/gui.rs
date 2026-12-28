use std::sync::mpsc::{Receiver, channel};
use std::thread;

use aftercut::check::Verdict;
use aftercut::cut::{Cut, find_cuts};
use aftercut::scan::Report;
use anyhow::{Result, anyhow};
use eframe::egui::{self, Color32, RichText};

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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([760.0, 560.0]).with_app_id("aftercut"),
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
                ui.colored_label(ui.visuals().error_fg_color, e);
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
            ui.colored_label(color, why);
            ui.add(egui::Label::new(RichText::new(f.path.display().to_string()).monospace()).wrap());
            ui.add(egui::Label::new(RichText::new(&f.advice).weak()).wrap());
            ui.add_space(10.0);
        }
    });
}
