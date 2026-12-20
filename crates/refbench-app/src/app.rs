//! RefBench desktop window: auth, drop slots, analyze, and local reports.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;

use eframe::egui::{self, Color32, RichText, Sense};
use refbench_app::drop::SessionFiles;
use refbench_app::job_state::{
    apply_progress, can_start_analyze, finish_analyze_err, finish_analyze_ok, finish_login_err,
    finish_login_ok, sign_out, start_analyze, start_login, warn_summary, AnalyzeState, LoginState,
};
use refbench_app::theme;
use refbench_core::config::{self, Config};
use refbench_core::oauth::{self, LoginOptions};
use refbench_core::{
    finish_pending_job, open, run_analyze_job, AnalyzeJobOutcome, AnalyzeJobRequest, JobProgress,
    PendingAnalyze,
};

const PRIVACY_NOTE: &str =
    "Audio stays 100% local — only the analysis is passed to RefBench servers.";
const DETAIL_FONT_SIZE: f32 = 14.0;
const HEADER_ICON_SIZE: f32 = 32.0;
const LOGIN_PERSIST_NOTE: &str =
    "After logging in, you may close the app. Login status will persist until you open the app again and explicitly log out.";

enum WorkerMsg {
    Progress(JobProgress),
    AnalyzeDone(Result<AnalyzeJobOutcome, String>),
    FinishDone(Result<refbench_core::AnalyzeJobResult, String>),
    LoginDone(Result<Config, String>),
}

pub struct RefBenchApp {
    config: Config,
    files: SessionFiles,
    sync_enabled: bool,
    analyze: AnalyzeState,
    login: LoginState,
    error: Option<String>,
    worker_rx: Option<Receiver<WorkerMsg>>,
    login_cancel: Option<Arc<AtomicBool>>,
    drop_error: Option<String>,
    pending: Option<PendingAnalyze>,
    icon_texture: Option<egui::TextureHandle>,
}

impl RefBenchApp {
    pub fn new() -> Self {
        let config = config::load();
        let signed_in = config::signed_in(&config);
        Self {
            login: if signed_in {
                LoginState::SignedIn {
                    email: config.email.clone(),
                }
            } else {
                LoginState::SignedOut
            },
            sync_enabled: signed_in,
            config,
            files: SessionFiles::new(),
            analyze: AnalyzeState::Idle,
            error: None,
            worker_rx: None,
            login_cancel: None,
            drop_error: None,
            pending: None,
            icon_texture: None,
        }
    }

    fn signed_in(&self) -> bool {
        config::signed_in(&self.config)
    }

    fn busy(&self) -> bool {
        matches!(self.analyze, AnalyzeState::Running { .. })
            || matches!(self.login, LoginState::Waiting)
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.worker_rx.as_ref() else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(WorkerMsg::Progress(progress)) => {
                    self.analyze = apply_progress(&progress);
                    ctx.request_repaint();
                }
                Ok(WorkerMsg::AnalyzeDone(result)) => {
                    self.worker_rx = None;
                    match result {
                        Ok(AnalyzeJobOutcome::Complete(done)) => {
                            self.pending = None;
                            self.analyze = finish_analyze_ok(done);
                            self.error = None;
                        }
                        Ok(AnalyzeJobOutcome::WarnMismatch { integrity, pending }) => {
                            self.pending = Some(pending);
                            self.analyze = AnalyzeState::WarnMismatch(warn_summary(&integrity));
                            self.error = None;
                        }
                        Err(err) => {
                            self.pending = None;
                            self.analyze = finish_analyze_err(err.clone());
                            self.error = Some(err);
                        }
                    }
                    break;
                }
                Ok(WorkerMsg::FinishDone(result)) => {
                    self.worker_rx = None;
                    self.pending = None;
                    match result {
                        Ok(done) => {
                            self.analyze = finish_analyze_ok(done);
                            self.error = None;
                        }
                        Err(err) => {
                            self.analyze = finish_analyze_err(err.clone());
                            self.error = Some(err);
                        }
                    }
                    break;
                }
                Ok(WorkerMsg::LoginDone(result)) => {
                    self.worker_rx = None;
                    self.login_cancel = None;
                    match result {
                        Ok(config) => {
                            self.config = config;
                            self.login = finish_login_ok(self.config.email.clone());
                            self.sync_enabled = true;
                            self.error = None;
                        }
                        Err(err) => {
                            self.login = finish_login_err(err.clone());
                            if !oauth::login_cancelled(&err) {
                                self.error = Some(err);
                            }
                        }
                    }
                    break;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.worker_rx = None;
                    break;
                }
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        match self.files.apply_paths(&dropped) {
            Ok(()) => self.drop_error = None,
            Err(err) => self.drop_error = Some(err),
        }
    }

    fn start_login(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.login_cancel = Some(cancel.clone());
        self.login = start_login();
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = oauth::login_with(LoginOptions {
                verbose: false,
                open_browser: true,
                cancel: Some(cancel),
                client_name: "refbench-app",
            });
            let _ = tx.send(WorkerMsg::LoginDone(result));
            ctx.request_repaint();
        });
    }

    fn cancel_login(&mut self) {
        if let Some(flag) = &self.login_cancel {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn start_analyze(&mut self, ctx: &egui::Context) {
        let Some(mix) = self.files.main_mix.clone() else {
            return;
        };
        if !can_start_analyze(true, &self.analyze) {
            return;
        }
        let request = AnalyzeJobRequest {
            mix,
            stems: self.files.stems.clone(),
            project_title: Some(self.files.project_title.clone()),
            label: Some(self.files.revision_label.clone()),
            sync: self.signed_in() && self.sync_enabled,
            allow_warn_mismatch: false,
        };
        self.pending = None;
        self.analyze = start_analyze();
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = run_analyze_job(&request, move |progress| {
                let _ = progress_tx.send(WorkerMsg::Progress(progress));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(WorkerMsg::AnalyzeDone(result));
            ctx.request_repaint();
        });
    }

    fn continue_partial_stems(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let sync = pending.request.sync;
        self.analyze = start_analyze();
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_ctx = ctx.clone();
            let result = finish_pending_job(pending, sync, move |progress| {
                let _ = progress_tx.send(WorkerMsg::Progress(progress));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(WorkerMsg::FinishDone(result));
            ctx.request_repaint();
        });
    }

    fn back_to_fix_stems(&mut self) {
        self.pending = None;
        self.analyze = AnalyzeState::Idle;
        self.error = None;
    }
}

impl eframe::App for RefBenchApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker(ctx);
        self.handle_dropped_files(ctx);
        let hovering = ctx.input(|input| !input.raw.hovered_files.is_empty());

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(theme::BG).inner_margin(16.0))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.header(ui, ctx);
                    ui.add_space(10.0);
                    self.drop_slots(ui);
                    ui.add_space(10.0);
                    self.project_fields(ui);
                    ui.add_space(12.0);
                    self.analyze_row(ui, ctx);
                    ui.add_space(10.0);
                    self.progress_and_results(ui);
                });
            });

        if hovering {
            let rect = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop-overlay"),
            ));
            painter.rect_filled(
                rect,
                0.0,
                Color32::from_rgba_unmultiplied(0x0B, 0x0C, 0x0F, 180),
            );
            painter.rect_stroke(
                rect.shrink(18.0),
                12.0,
                egui::Stroke::new(2.0, theme::AMBER),
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop mix, stems, or a folder",
                egui::FontId::proportional(22.0),
                theme::AMBER,
            );
        }
    }
}

impl RefBenchApp {
    fn header_icon_texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        if self.icon_texture.is_none() {
            if let Ok(icon) = refbench_app::decode_app_icon() {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                );
                self.icon_texture =
                    Some(ctx.load_texture("refbench-icon", image, egui::TextureOptions::LINEAR));
            }
        }
        self.icon_texture.clone()
    }

    fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            if let Some(texture) = self.header_icon_texture(ctx) {
                let size = egui::vec2(HEADER_ICON_SIZE, HEADER_ICON_SIZE);
                ui.add(
                    egui::Image::from_texture(&texture)
                        .fit_to_exact_size(size)
                        .sense(Sense::hover()),
                );
            }
            ui.label(
                RichText::new("RefBench")
                    .font(theme::title_font())
                    .color(theme::TEXT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.signed_in() {
                    if ui.button("Sign Out").clicked() {
                        match oauth::logout() {
                            Ok(config) => {
                                self.config = config;
                                self.login = sign_out();
                                self.sync_enabled = false;
                            }
                            Err(err) => self.error = Some(err),
                        }
                    }
                } else if matches!(self.login, LoginState::Waiting) {
                    if ui.button("Cancel").clicked() {
                        self.cancel_login();
                    }
                } else if ui
                    .add_enabled(!self.busy(), egui::Button::new("Sign In"))
                    .clicked()
                {
                    self.start_login(ctx);
                }
                ui.label(
                    RichText::new(config::status_line(&self.config))
                        .color(if self.signed_in() {
                            theme::OK
                        } else {
                            theme::MUTED
                        })
                        .size(DETAIL_FONT_SIZE),
                );
            });
        });
        ui.label(
            RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                .color(theme::MUTED)
                .size(DETAIL_FONT_SIZE),
        );
        ui.label(
            RichText::new(PRIVACY_NOTE)
                .color(theme::MUTED)
                .size(DETAIL_FONT_SIZE),
        );
        ui.label(
            RichText::new(LOGIN_PERSIST_NOTE)
                .color(theme::MUTED)
                .size(DETAIL_FONT_SIZE),
        );
        if matches!(self.login, LoginState::Waiting) {
            ui.label(
                RichText::new("Waiting for browser sign-in… complete login in the opened window.")
                    .color(theme::CYAN),
            );
        }
        if let Some(err) = &self.error {
            ui.add_space(6.0);
            egui::Frame::none()
                .fill(Color32::from_rgb(0x2A, 0x16, 0x16))
                .stroke(egui::Stroke::new(1.0, theme::CRITICAL))
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.label(RichText::new(err).color(theme::CRITICAL));
                });
        }
    }

    fn drop_slots(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Main Mix").color(theme::AMBER).strong());
        egui::Frame::none()
            .fill(theme::PANEL)
            .stroke(egui::Stroke::new(1.0, theme::BORDER))
            .inner_margin(10.0)
            .show(ui, |ui| {
                match &self.files.main_mix {
                    Some(path) => {
                        ui.label(path.display().to_string());
                    }
                    None => {
                        ui.label(
                            RichText::new("Drop a WAV, AIFF, or FLAC mix here").color(theme::MUTED),
                        );
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Choose Main Mix…").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Audio", &["wav", "aif", "aiff", "flac"])
                            .pick_file()
                        {
                            self.files.set_main_mix(path);
                        }
                    }
                    if ui.button("Choose Folder…").clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() {
                            if let Err(err) = self.files.apply_paths(&[path]) {
                                self.drop_error = Some(err);
                            }
                        }
                    }
                });
            });

        ui.add_space(8.0);
        ui.label(RichText::new("Bus Stems").color(theme::CYAN).strong());
        egui::Frame::none()
            .fill(theme::PANEL)
            .stroke(egui::Stroke::new(1.0, theme::BORDER))
            .inner_margin(10.0)
            .show(ui, |ui| {
                if self.files.stems.is_empty() {
                    ui.label(
                        RichText::new("Optional. Drop stems or a folder of buses.")
                            .color(theme::MUTED),
                    );
                }
                let mut promote = None;
                let mut remove = None;
                for (index, path) in self.files.stems.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(path.file_name().and_then(|n| n.to_str()).unwrap_or("stem"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Remove").clicked() {
                                remove = Some(index);
                            }
                            if ui.button("Make Main").clicked() {
                                promote = Some(index);
                            }
                        });
                    });
                }
                if let Some(index) = promote {
                    self.files.promote_stem(index);
                }
                if let Some(index) = remove {
                    self.files.remove_stem(index);
                }
                ui.horizontal(|ui| {
                    if ui.button("Add Bus Stems…").clicked() {
                        if let Some(paths) = rfd::FileDialog::new()
                            .add_filter("Audio", &["wav", "aif", "aiff", "flac"])
                            .pick_files()
                        {
                            self.files.add_stems(&paths);
                        }
                    }
                    if ui.button("Clear").clicked() {
                        self.files.clear();
                    }
                });
            });
        if let Some(err) = &self.drop_error {
            ui.label(RichText::new(err).color(theme::CRITICAL).small());
        }
    }

    fn project_fields(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Project Title");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.files.project_title)
                    .hint_text("Night Bus")
                    .desired_width(260.0),
            );
            if response.changed() {
                self.files.title_is_auto = false;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Revision Label");
            ui.add(
                egui::TextEdit::singleline(&mut self.files.revision_label)
                    .hint_text("v1, Mix 2")
                    .desired_width(180.0),
            );
        });
        ui.add_enabled_ui(self.signed_in(), |ui| {
            ui.checkbox(&mut self.sync_enabled, "Sync analysis to RefBench account");
        });
        if !self.signed_in() {
            ui.label(
                RichText::new("Sign in to sync. Local reports are still written next to the mix.")
                    .color(theme::MUTED)
                    .size(DETAIL_FONT_SIZE),
            );
        }
    }

    fn analyze_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let enabled = can_start_analyze(self.files.main_mix.is_some(), &self.analyze)
            && !matches!(self.login, LoginState::Waiting);
        let label = if self.signed_in() && self.sync_enabled {
            "Analyze & Sync"
        } else {
            "Analyze Locally"
        };
        let button =
            egui::Button::new(RichText::new(label).color(Color32::from_rgb(0x14, 0x10, 0x0A)))
                .fill(theme::AMBER);
        if ui.add_enabled(enabled, button).clicked() {
            self.start_analyze(ctx);
        }
    }

    fn progress_and_results(&mut self, ui: &mut egui::Ui) {
        match &self.analyze {
            AnalyzeState::Idle => {}
            AnalyzeState::Running { status, fraction } => {
                ui.label(RichText::new(status).color(theme::CYAN));
                ui.add(egui::ProgressBar::new(*fraction).desired_width(ui.available_width()));
            }
            AnalyzeState::Failed(err) => {
                ui.label(RichText::new(err).color(theme::CRITICAL));
            }
            AnalyzeState::WarnMismatch(summary) => {
                let summary = summary.clone();
                egui::Frame::none()
                    .fill(Color32::from_rgb(0x2A, 0x22, 0x12))
                    .stroke(egui::Stroke::new(1.0, theme::AMBER))
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Stem pre-flight warning")
                                .color(theme::AMBER)
                                .strong(),
                        );
                        ui.label("The stem sum does not match the Main Mix closely enough to trust bus attribution. Review the findings, then continue with partial stems or go back and fix the files.");
                        if let Some(value) = summary.null_residual_db {
                            ui.label(format!("Null residual: {value:.2} dB"));
                        }
                        if let Some(value) = summary.lag_ms {
                            ui.label(format!("Lag: {value:.2} ms"));
                        }
                        if let Some(value) = summary.gain_offset_db {
                            ui.label(format!("Gain offset: {value:.2} dB"));
                        }
                        for cause in &summary.likely_causes {
                            ui.label(format!("Likely cause: {cause}"));
                        }
                        for band in &summary.missing_bands {
                            ui.label(format!("Missing band: {band}"));
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Continue anyway with partial stems").clicked() {
                                self.continue_partial_stems(ui.ctx());
                            }
                            if ui.button("Back to fix stems").clicked() {
                                self.back_to_fix_stems();
                            }
                        });
                    });
            }
            AnalyzeState::Succeeded(summary) => {
                egui::Frame::none()
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER))
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Analysis").color(theme::OK).strong());
                        ui.columns(4, |cols| {
                            metric(
                                &mut cols[0],
                                "Integrated LUFS",
                                summary.integrated_lufs,
                                "LUFS",
                            );
                            metric(&mut cols[1], "True Peak", summary.true_peak_dbtp, "dBTP");
                            metric(&mut cols[2], "Loudness Range", summary.lra_lu, "LU");
                            cols[3].label(RichText::new("Stems").color(theme::MUTED).small());
                            cols[3].label(format!("{}", summary.stem_count));
                        });
                        ui.add_space(6.0);
                        match summary.stem_integrity_status.as_deref() {
                            Some("pass") => {
                                ui.label(
                                    RichText::new("Stem pre-flight passed")
                                        .color(theme::OK)
                                        .strong(),
                                );
                            }
                            Some("mix_bus_delta") => {
                                ui.label(
                                    RichText::new("Mix-bus processing delta")
                                        .color(theme::CYAN)
                                        .strong(),
                                );
                                if let Some(note) = &summary.stem_integrity_note {
                                    ui.label(RichText::new(note).color(theme::MUTED));
                                }
                            }
                            Some("warn_mismatch") => {
                                ui.label(
                                    RichText::new(
                                        "Continued with partial stems after a pre-flight warning.",
                                    )
                                    .color(theme::AMBER),
                                );
                            }
                            _ => {}
                        }
                        if let Some(sync) = &summary.sync_summary {
                            ui.label(RichText::new(sync).color(theme::OK));
                        } else {
                            ui.label(
                                RichText::new("Saved locally. Analysis was not uploaded.")
                                    .color(theme::MUTED),
                            );
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Open .txt report").clicked() {
                                if let Err(err) =
                                    open::open_path(std::path::Path::new(&summary.text_path))
                                {
                                    self.error = Some(err);
                                }
                            }
                            if ui.button("Open .json report").clicked() {
                                if let Err(err) =
                                    open::open_path(std::path::Path::new(&summary.json_path))
                                {
                                    self.error = Some(err);
                                }
                            }
                            if ui.button("Reveal folder").clicked() {
                                if let Err(err) =
                                    open::reveal_path(std::path::Path::new(&summary.text_path))
                                {
                                    self.error = Some(err);
                                }
                            }
                        });
                    });
            }
        }
        let _ = Sense::hover();
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: Option<f64>, unit: &str) {
    ui.label(RichText::new(label).color(theme::MUTED).small());
    match value {
        Some(value) => ui.label(format!("{value:.2} {unit}")),
        None => ui.label("n/a"),
    };
}
