//! RefBench desktop window: auth, drop slots, analyze, and local reports.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;

use eframe::egui::{self, Color32, RichText, Sense};
use refbench_app::account::{
    account_header_label, detail_for_plan, plan_from_auth_me, plan_label, reference_track_unlocked,
    REFERENCE_TRACK_LOCKED_HINT,
};
use refbench_app::bounce_stage::{infer_bounce_stage_from_path, BounceStage};
use refbench_app::drop::{
    session_lossy_notice, stem_display_name, SessionFiles, ALL_AUDIO_EXTENSIONS,
    LOSSLESS_AUDIO_EXTENSIONS,
};
use refbench_app::job_state::{
    apply_progress, can_start_analyze, finish_analyze_err, finish_analyze_ok, finish_login_err,
    finish_login_ok, has_analyze_destination, sign_out, start_analyze, start_login, warn_summary,
    AnalyzeState, LoginState, NO_OUTPUT_DESTINATION_HINT,
};
use refbench_app::project_fields::{optional_field_value, PROJECT_TITLE_HINT, REVISION_LABEL_HINT};
use refbench_app::theme;
use refbench_app::ui_copy::{
    ANALYZE_LOCAL_LABEL, ANALYZE_SYNC_LABEL, CHOOSE_FOLDER_LABEL, CHOOSE_MIX_LABEL, MAKE_MIX_LABEL,
    REFERENCE_AGENT_LABEL, REFERENCE_BUNDLE_LABEL, REFERENCE_TRACK_LABEL, REMOVE_STEM_LABEL,
    SECTION_BOUNCE_STAGE, SECTION_BUS_STEMS, SECTION_MAIN_MIX, SECTION_REFERENCE_TARGET,
    SIGN_OUT_LABEL,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use refbench_app::update::apply_update;
use refbench_app::update::{
    check_for_update, update_version_label, CheckDecision, DesktopManifest, UpdateProgress,
    CURRENT_VERSION,
};
use refbench_core::config::{self, Config};
use refbench_core::oauth::{self, LoginOptions};
use refbench_core::{
    finish_pending_job, list_collections, open, run_analyze_job, search_tracks, AnalyzeJobOutcome,
    AnalyzeJobRequest, CollectionChoice, JobProgress, PendingAnalyze, ReferenceTarget, TrackChoice,
};

const PRIVACY_NOTE: &str =
    "Audio stays 100% local — only the analysis is passed to RefBench servers.";
const DETAIL_FONT_SIZE: f32 = 14.0;
const HEADER_ICON_SIZE: f32 = 32.0;
const LOGIN_PERSIST_NOTE_LEAD: &str = "After logging in, you may close the app.";
const LOGIN_PERSIST_NOTE_TAIL: &str =
    "Login status will persist until you open the app again and explicitly log out.";
const HEADER_INTRO_SPACING_Y: f32 = 2.0;
const SIGNED_OUT_REFERENCE_HINT: &str =
    "Sign in to browse reference bundles and tracks, or let your agent pick later.";
const PROJECT_LABELS: [&str; 2] = ["Project Title", "Revision Label"];
const SECTION_CARD_WIDTH: f32 = 616.0;
const SECTION_HEADING_TOP_SPACE: f32 = 31.0;
const SECTION_HEADING_CARD_GAP: f32 = 7.0;
const PROJECT_FIELDS_TOP_SPACE: f32 = 40.0;
const REVISION_CHECKBOX_GAP: f32 = 12.0;
const SECTION_CARD_RADIUS: f32 = 8.0;
const DEFAULT_ITEM_SPACING_Y: f32 = 8.0;

enum WorkerMsg {
    Progress(JobProgress),
    AnalyzeDone(Result<AnalyzeJobOutcome, String>),
    FinishDone(Result<refbench_core::AnalyzeJobResult, String>),
    LoginDone(Result<Config, String>),
}

enum PlanFetch {
    Resolved(Option<String>),
    Failed,
}

enum CatalogMsg {
    Collections(Result<Vec<CollectionChoice>, String>),
    Tracks(Result<Vec<TrackChoice>, String>),
}

enum UpdateMsg {
    Check(CheckDecision),
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    Progress(UpdateProgress),
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    Failed(String),
}

struct RequiredUpdate {
    manifest: DesktopManifest,
    busy: bool,
    status: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReferenceMode {
    Agent,
    Bundle,
    Track,
}

pub struct RefBenchApp {
    config: Config,
    files: SessionFiles,
    sync_enabled: bool,
    save_local_copy: bool,
    analyze: AnalyzeState,
    login: LoginState,
    error: Option<String>,
    worker_rx: Option<Receiver<WorkerMsg>>,
    login_cancel: Option<Arc<AtomicBool>>,
    drop_error: Option<String>,
    pending: Option<PendingAnalyze>,
    icon_texture: Option<egui::TextureHandle>,
    confirmed_lossy: HashMap<PathBuf, bool>,
    reference_mode: ReferenceMode,
    collections: Vec<CollectionChoice>,
    collections_loading: bool,
    collections_error: Option<String>,
    selected_collection: Option<String>,
    track_query: String,
    track_results: Vec<TrackChoice>,
    track_searching: bool,
    track_error: Option<String>,
    selected_track: Option<TrackChoice>,
    collections_rx: Option<Receiver<CatalogMsg>>,
    tracks_rx: Option<Receiver<CatalogMsg>>,
    bounce_stage: BounceStage,
    bounce_stage_manual: bool,
    update_rx: Option<Receiver<UpdateMsg>>,
    required_update: Option<RequiredUpdate>,
    plan: Option<String>,
    plan_rx: Option<Receiver<PlanFetch>>,
}

impl RefBenchApp {
    pub fn new() -> Self {
        let config = config::load();
        let signed_in = config::signed_in(&config);
        let cached_plan = if signed_in { config.plan.clone() } else { None };
        let mut app = Self {
            login: if signed_in {
                LoginState::SignedIn {
                    email: config.email.clone(),
                }
            } else {
                LoginState::SignedOut
            },
            sync_enabled: signed_in && config::sync_analysis_enabled(&config),
            save_local_copy: config.save_local_copy,
            config,
            files: SessionFiles::new(),
            analyze: AnalyzeState::Idle,
            error: None,
            worker_rx: None,
            login_cancel: None,
            drop_error: None,
            pending: None,
            icon_texture: None,
            confirmed_lossy: HashMap::new(),
            reference_mode: ReferenceMode::Agent,
            collections: Vec::new(),
            collections_loading: false,
            collections_error: None,
            selected_collection: None,
            track_query: String::new(),
            track_results: Vec::new(),
            track_searching: false,
            track_error: None,
            selected_track: None,
            collections_rx: None,
            tracks_rx: None,
            bounce_stage: BounceStage::Mix,
            bounce_stage_manual: false,
            update_rx: None,
            required_update: None,
            plan: cached_plan,
            plan_rx: None,
        };
        app.start_update_check();
        if signed_in {
            app.start_plan_fetch();
        }
        app
    }

    fn start_plan_fetch(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.plan_rx = Some(rx);
        thread::spawn(move || {
            let fetched = match oauth::whoami() {
                Ok(me) => PlanFetch::Resolved(plan_from_auth_me(&me)),
                Err(_) => PlanFetch::Failed,
            };
            let _ = tx.send(fetched);
        });
    }

    fn poll_plan(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.plan_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(PlanFetch::Resolved(plan)) => {
                self.plan = plan;
                if let Ok(config) = config::save_plan(self.plan.as_deref()) {
                    self.config = config;
                }
                self.plan_rx = None;
                self.reset_locked_reference_track();
                ctx.request_repaint();
            }
            Ok(PlanFetch::Failed) => {
                self.plan_rx = None;
            }
            Err(TryRecvError::Empty) => ctx.request_repaint(),
            Err(TryRecvError::Disconnected) => {
                self.plan_rx = None;
            }
        }
    }

    fn start_update_check(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let api_url = self.config.api_url.clone();
        thread::spawn(move || {
            let decision = check_for_update(&api_url, CURRENT_VERSION);
            let _ = tx.send(UpdateMsg::Check(decision));
        });
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update_rx.as_ref() else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(UpdateMsg::Check(CheckDecision::Allow)) => {
                    self.update_rx = None;
                    break;
                }
                Ok(UpdateMsg::Check(CheckDecision::Require(manifest))) => {
                    self.required_update = Some(RequiredUpdate {
                        manifest,
                        busy: false,
                        status: None,
                        error: None,
                    });
                    self.update_rx = None;
                    ctx.request_repaint();
                    break;
                }
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                Ok(UpdateMsg::Progress(progress)) => {
                    if let Some(update) = self.required_update.as_mut() {
                        update.status = Some(progress_label(progress).to_string());
                    }
                    ctx.request_repaint();
                }
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                Ok(UpdateMsg::Failed(err)) => {
                    if let Some(update) = self.required_update.as_mut() {
                        update.busy = false;
                        update.status = None;
                        update.error = Some(err);
                    }
                    self.update_rx = None;
                    ctx.request_repaint();
                    break;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.update_rx = None;
                    break;
                }
            }
        }
    }

    fn start_self_update(&mut self, ctx: &egui::Context) {
        let Some(update) = self.required_update.as_mut() else {
            return;
        };
        if update.busy {
            return;
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = ctx;
            oauth::open_browser(&update.manifest.releases_url);
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            update.busy = true;
            update.error = None;
            update.status = Some(progress_label(UpdateProgress::Downloading).to_string());
            let manifest = update.manifest.clone();
            let (tx, rx) = mpsc::channel();
            self.update_rx = Some(rx);
            let ctx = ctx.clone();
            thread::spawn(move || {
                let progress_tx = tx.clone();
                let progress_ctx = ctx.clone();
                let result = apply_update(&manifest, move |progress| {
                    let _ = progress_tx.send(UpdateMsg::Progress(progress));
                    progress_ctx.request_repaint();
                });
                if let Err(err) = result {
                    let _ = tx.send(UpdateMsg::Failed(err));
                    ctx.request_repaint();
                }
            });
        }
    }

    fn show_update_overlay(&mut self, ctx: &egui::Context) {
        let Some(update) = self.required_update.as_ref() else {
            return;
        };
        let manifest = update.manifest.clone();
        let busy = update.busy;
        let status = update.status.clone();
        let error = update.error.clone();
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("mandatory-update-lock"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_rgba_unmultiplied(0x0B, 0x0C, 0x0F, 220),
                );
                let card = egui::Rect::from_center_size(screen.center(), egui::vec2(460.0, 320.0));
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(card), |ui| {
                    egui::Frame::none()
                        .fill(theme::PANEL)
                        .stroke(egui::Stroke::new(1.0, theme::AMBER))
                        .inner_margin(20.0)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Update required")
                                    .color(theme::AMBER)
                                    .strong()
                                    .size(22.0),
                            );
                            ui.add_space(8.0);
                            ui.label(update_version_label(
                                CURRENT_VERSION,
                                &manifest.latest_version,
                            ));
                            if !manifest.release_notes.is_empty() {
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(&manifest.release_notes).color(theme::MUTED),
                                );
                            }
                            if let Some(status) = &status {
                                ui.add_space(10.0);
                                ui.label(RichText::new(status).color(theme::CYAN));
                            }
                            if let Some(error) = &error {
                                ui.add_space(10.0);
                                ui.label(RichText::new(error).color(theme::CRITICAL));
                                ui.hyperlink_to("Open the latest release", &manifest.releases_url);
                            }
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                let update_label =
                                    if cfg!(any(target_os = "windows", target_os = "macos")) {
                                        "Update & Restart"
                                    } else {
                                        "Open download page"
                                    };
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(
                                            RichText::new(update_label)
                                                .size(theme::BUTTON_FONT_SIZE),
                                        ),
                                    )
                                    .clicked()
                                {
                                    self.start_self_update(ui.ctx());
                                }
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(
                                            RichText::new("Quit").size(theme::BUTTON_FONT_SIZE),
                                        ),
                                    )
                                    .clicked()
                                {
                                    std::process::exit(0);
                                }
                            });
                        });
                });
            });
    }

    pub fn with_paths(paths: Vec<PathBuf>) -> Self {
        let mut app = Self::new();
        if !paths.is_empty() {
            match app.files.apply_paths(&paths) {
                Ok(()) => {
                    app.refresh_lossy_confirmation();
                    app.hint_bounce_stage();
                }
                Err(err) => app.drop_error = Some(err),
            }
        }
        app
    }

    fn signed_in(&self) -> bool {
        config::signed_in(&self.config)
    }

    fn busy(&self) -> bool {
        matches!(self.analyze, AnalyzeState::Running { .. })
            || matches!(self.login, LoginState::Waiting)
    }

    fn poll_catalog(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.collections_rx.as_ref() {
            match rx.try_recv() {
                Ok(CatalogMsg::Collections(result)) => {
                    self.collections_rx = None;
                    self.collections_loading = false;
                    match result {
                        Ok(items) => {
                            self.collections = items;
                            self.collections_error = None;
                            if self.selected_collection.as_ref().is_some_and(|slug| {
                                !self.collections.iter().any(|item| item.slug == *slug)
                            }) {
                                self.selected_collection = None;
                            }
                        }
                        Err(err) => self.collections_error = Some(err),
                    }
                    ctx.request_repaint();
                }
                Ok(CatalogMsg::Tracks(_)) => {}
                Err(TryRecvError::Empty) => ctx.request_repaint(),
                Err(TryRecvError::Disconnected) => {
                    self.collections_rx = None;
                    self.collections_loading = false;
                }
            }
        }
        if let Some(rx) = self.tracks_rx.as_ref() {
            match rx.try_recv() {
                Ok(CatalogMsg::Tracks(result)) => {
                    self.tracks_rx = None;
                    self.track_searching = false;
                    match result {
                        Ok(items) => {
                            self.track_results = items;
                            self.track_error = None;
                        }
                        Err(err) => {
                            self.track_results.clear();
                            self.track_error = Some(err);
                        }
                    }
                    ctx.request_repaint();
                }
                Ok(CatalogMsg::Collections(_)) => {}
                Err(TryRecvError::Empty) => ctx.request_repaint(),
                Err(TryRecvError::Disconnected) => {
                    self.tracks_rx = None;
                    self.track_searching = false;
                }
            }
        }
    }

    fn load_collections(&mut self, ctx: &egui::Context) {
        if !self.signed_in() || self.collections_loading {
            return;
        }
        self.collections_loading = true;
        self.collections_error = None;
        let (tx, rx) = mpsc::channel();
        self.collections_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = list_collections(&config::load());
            let _ = tx.send(CatalogMsg::Collections(result));
            ctx.request_repaint();
        });
    }

    fn search_reference_tracks(&mut self, ctx: &egui::Context) {
        if !self.signed_in() || self.track_searching {
            return;
        }
        let query = self.track_query.trim().to_string();
        if query.is_empty() {
            self.track_error = Some("Enter a track title, artist, or album.".into());
            return;
        }
        self.track_searching = true;
        self.track_error = None;
        let (tx, rx) = mpsc::channel();
        self.tracks_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = search_tracks(&config::load(), &query, 20);
            let _ = tx.send(CatalogMsg::Tracks(result));
            ctx.request_repaint();
        });
    }

    fn reference_target(&self) -> ReferenceTarget {
        match self.reference_mode {
            ReferenceMode::Agent => ReferenceTarget::agent(),
            ReferenceMode::Bundle => self
                .selected_collection
                .as_deref()
                .filter(|slug| !slug.is_empty())
                .map(ReferenceTarget::bundle)
                .unwrap_or_else(ReferenceTarget::agent),
            ReferenceMode::Track => self
                .selected_track
                .as_ref()
                .map(|track| ReferenceTarget::track(track.id.clone(), track.label()))
                .unwrap_or_else(ReferenceTarget::agent),
        }
    }

    fn clear_reference_catalog(&mut self) {
        self.collections.clear();
        self.collections_loading = false;
        self.collections_error = None;
        self.selected_collection = None;
        self.track_results.clear();
        self.track_searching = false;
        self.track_error = None;
        self.selected_track = None;
        self.collections_rx = None;
        self.tracks_rx = None;
        self.reference_mode = ReferenceMode::Agent;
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
                            self.refresh_lossy_confirmation();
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
                            self.sync_enabled = config::sync_analysis_enabled(&self.config);
                            self.save_local_copy = self.config.save_local_copy;
                            self.error = None;
                            self.plan = self.config.plan.clone();
                            self.start_plan_fetch();
                            self.load_collections(ctx);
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
            Ok(()) => {
                self.drop_error = None;
                self.refresh_lossy_confirmation();
                self.hint_bounce_stage();
            }
            Err(err) => self.drop_error = Some(err),
        }
    }

    fn hint_bounce_stage(&mut self) {
        if self.bounce_stage_manual {
            return;
        }
        self.bounce_stage = infer_bounce_stage_from_path(self.files.main_mix.as_deref());
    }

    fn refresh_lossy_confirmation(&mut self) {
        let mut paths = Vec::new();
        if let Some(mix) = &self.files.main_mix {
            paths.push(mix.clone());
        }
        paths.extend(self.files.stems.iter().cloned());
        self.confirmed_lossy
            .retain(|path, _| paths.iter().any(|item| item == path));
        for path in paths {
            if self.confirmed_lossy.contains_key(&path) {
                continue;
            }
            if let Ok(probe) = refbench_dsp::probe_file(&path) {
                self.confirmed_lossy.insert(path, probe.lossy);
            }
        }
    }

    fn lossy_notice(&self) -> Option<&'static str> {
        session_lossy_notice(&self.files, &self.confirmed_lossy)
    }

    fn amber_notice(ui: &mut egui::Ui, text: &str) {
        egui::Frame::none()
            .fill(Color32::from_rgb(0x2A, 0x22, 0x12))
            .stroke(egui::Stroke::new(1.0, theme::AMBER))
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.label(RichText::new(text).color(theme::AMBER));
            });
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
        if !can_start_analyze(true, &self.analyze)
            || !has_analyze_destination(self.save_local_copy, self.signed_in(), self.sync_enabled)
        {
            return;
        }
        let request = AnalyzeJobRequest {
            mix,
            stems: self.files.stems.clone(),
            project_title: optional_field_value(&self.files.project_title).map(str::to_string),
            label: optional_field_value(&self.files.revision_label).map(str::to_string),
            sync: self.signed_in() && self.sync_enabled,
            allow_warn_mismatch: false,
            reference_target: self.reference_target(),
            save_local: self.save_local_copy,
            stage: Some(self.bounce_stage.as_str().to_string()),
            detail: if self.signed_in() {
                detail_for_plan(self.plan.as_deref())
            } else {
                detail_for_plan(None)
            },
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

    fn persist_gui_preferences(&mut self) {
        let sync_analysis = if self.signed_in() {
            Some(self.sync_enabled)
        } else {
            None
        };
        match config::save_gui_preferences(self.save_local_copy, sync_analysis) {
            Ok(config) => self.config = config,
            Err(err) => self.error = Some(err),
        }
    }
}

impl eframe::App for RefBenchApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_update(ctx);
        self.poll_worker(ctx);
        self.poll_catalog(ctx);
        self.poll_plan(ctx);
        if self.signed_in()
            && self.collections.is_empty()
            && !self.collections_loading
            && self.collections_error.is_none()
            && self.collections_rx.is_none()
        {
            self.load_collections(ctx);
        }
        self.handle_dropped_files(ctx);
        let hovering = ctx.input(|input| !input.raw.hovered_files.is_empty());

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(theme::BG).inner_margin(16.0))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.header(ui, ctx);
                    self.drop_slots(ui);
                    self.bounce_stage_section(ui);
                    self.reference_target_section(ui, ctx);
                    ui.add_space((PROJECT_FIELDS_TOP_SPACE - DEFAULT_ITEM_SPACING_Y).max(0.0));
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

        if self.required_update.is_some() {
            self.show_update_overlay(ctx);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_gui_preferences();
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
                    if sign_out_chip(ui).clicked() {
                        match oauth::logout() {
                            Ok(config) => {
                                self.config = config;
                                self.login = sign_out();
                                self.sync_enabled = false;
                                self.plan = None;
                                self.plan_rx = None;
                                self.clear_reference_catalog();
                            }
                            Err(err) => self.error = Some(err),
                        }
                    }
                    if let Some(plan) = self.plan.as_deref() {
                        plan_chip(ui, plan_label(Some(plan)));
                    }
                } else if matches!(self.login, LoginState::Waiting) {
                    if ui.button("Cancel").clicked() {
                        self.cancel_login();
                    }
                } else if primary_cta_button(ui, "Sign In", !self.busy()).clicked() {
                    self.start_login(ctx);
                }
                ui.label(
                    RichText::new(account_header_label(
                        self.config.email.as_deref(),
                        config::logged_in(&self.config),
                        config::has_api_key(&self.config),
                    ))
                    .color(if self.signed_in() {
                        theme::HEADER_EMAIL
                    } else {
                        theme::MUTED
                    })
                    .size(DETAIL_FONT_SIZE),
                );
            });
        });
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = HEADER_INTRO_SPACING_Y;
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
                RichText::new(LOGIN_PERSIST_NOTE_LEAD)
                    .color(theme::MUTED)
                    .size(DETAIL_FONT_SIZE),
            );
            ui.label(
                RichText::new(LOGIN_PERSIST_NOTE_TAIL)
                    .color(theme::MUTED)
                    .size(DETAIL_FONT_SIZE),
            );
        });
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
        section_heading(ui, SECTION_MAIN_MIX);
        section_card(ui, |ui| {
            match &self.files.main_mix {
                Some(path) => {
                    ui.label(path.display().to_string());
                }
                None => {
                    ui.label(
                        RichText::new("Drop a WAV, AIFF, FLAC, or other audio mix here")
                            .color(theme::MUTED),
                    );
                }
            }
            ui.horizontal(|ui| {
                if ui.button(CHOOSE_MIX_LABEL).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Lossless audio", LOSSLESS_AUDIO_EXTENSIONS)
                        .add_filter("All audio", ALL_AUDIO_EXTENSIONS)
                        .pick_file()
                    {
                        self.files.set_main_mix(path);
                        self.hint_bounce_stage();
                        self.refresh_lossy_confirmation();
                    }
                }
                if ui.button(CHOOSE_FOLDER_LABEL).clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        if let Err(err) = self.files.apply_paths(&[path]) {
                            self.drop_error = Some(err);
                        } else {
                            self.refresh_lossy_confirmation();
                            self.hint_bounce_stage();
                        }
                    }
                }
            });
        });

        section_heading(ui, SECTION_BUS_STEMS);
        section_card(ui, |ui| {
            if self.files.stems.is_empty() {
                ui.label(
                    RichText::new("Optional. Drop stems or a folder of buses.").color(theme::MUTED),
                );
            }
            let mut promote = None;
            let mut remove = None;
            for (index, path) in self.files.stems.iter().enumerate() {
                ui.horizontal(|ui| {
                    // Allocate the trailing actions first so a long filename
                    // truncates in the remaining width instead of colliding.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(REMOVE_STEM_LABEL).clicked() {
                            remove = Some(index);
                        }
                        if ui.button(MAKE_MIX_LABEL).clicked() {
                            promote = Some(index);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let filename = stem_display_name(path);
                            ui.add(egui::Label::new(filename).truncate())
                                .on_hover_text(filename);
                        });
                    });
                });
            }
            if let Some(index) = promote {
                self.files.promote_stem(index);
                self.refresh_lossy_confirmation();
            }
            if let Some(index) = remove {
                self.files.remove_stem(index);
                self.refresh_lossy_confirmation();
            }
            ui.horizontal(|ui| {
                if ui.button("Add Bus Stems…").clicked() {
                    if let Some(paths) = rfd::FileDialog::new()
                        .add_filter("Lossless audio", LOSSLESS_AUDIO_EXTENSIONS)
                        .add_filter("All audio", ALL_AUDIO_EXTENSIONS)
                        .pick_files()
                    {
                        self.files.add_stems(&paths);
                        self.refresh_lossy_confirmation();
                    }
                }
                if ui.button("Clear").clicked() {
                    self.files.clear();
                    self.confirmed_lossy.clear();
                    self.bounce_stage = BounceStage::Mix;
                    self.bounce_stage_manual = false;
                }
            });
        });
        if let Some(notice) = self.lossy_notice() {
            ui.add_space(6.0);
            with_section_column(ui, |ui| {
                Self::amber_notice(ui, notice);
            });
        }
        if let Some(err) = &self.drop_error {
            with_section_column(ui, |ui| {
                ui.label(RichText::new(err).color(theme::CRITICAL).small());
            });
        }
    }

    fn bounce_stage_section(&mut self, ui: &mut egui::Ui) {
        section_heading(ui, SECTION_BOUNCE_STAGE);
        section_card(ui, |ui| {
            ui.horizontal(|ui| {
                self.bounce_stage_pill(ui, BounceStage::Mix);
                self.bounce_stage_pill(ui, BounceStage::Master);
            });
            let hint = match self.bounce_stage {
                BounceStage::Mix => {
                    "Mix / Pre-Master compares loudness-matched tone and stereo. Loudness, crest, and PLR are treated as mastering headroom."
                }
                BounceStage::Master => {
                    "Master scores loudness, ceiling, and limiting against finished commercial masters."
                }
            };
            ui.label(
                RichText::new(hint)
                    .color(theme::MUTED)
                    .size(DETAIL_FONT_SIZE),
            );
        });
    }

    fn bounce_stage_pill(&mut self, ui: &mut egui::Ui, stage: BounceStage) {
        let selected = self.bounce_stage == stage;
        if toggle_button(ui, stage.label(), selected, true).clicked() {
            self.bounce_stage = stage;
            self.bounce_stage_manual = true;
        }
    }

    fn reference_track_locked(&self) -> bool {
        self.signed_in() && !reference_track_unlocked(self.plan.as_deref())
    }

    fn reset_locked_reference_track(&mut self) {
        if self.reference_track_locked() && self.reference_mode == ReferenceMode::Track {
            self.reference_mode = ReferenceMode::Agent;
            self.selected_track = None;
        }
    }

    fn reference_target_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.reset_locked_reference_track();
        section_heading(ui, SECTION_REFERENCE_TARGET);
        section_card(ui, |ui| {
            ui.horizontal(|ui| {
                self.reference_mode_pill(ui, ReferenceMode::Agent, REFERENCE_AGENT_LABEL, true);
                self.reference_mode_pill(ui, ReferenceMode::Bundle, REFERENCE_BUNDLE_LABEL, true);
                self.reference_mode_pill(
                    ui,
                    ReferenceMode::Track,
                    REFERENCE_TRACK_LABEL,
                    !self.reference_track_locked(),
                );
            });
            if !self.signed_in() {
                ui.label(
                    RichText::new(SIGNED_OUT_REFERENCE_HINT)
                        .color(theme::MUTED)
                        .size(DETAIL_FONT_SIZE),
                );
                return;
            }
            match self.reference_mode {
                ReferenceMode::Agent => {
                    ui.label(
                        RichText::new(
                            "Your agent will choose a reference bundle or track in chat.",
                        )
                        .color(theme::MUTED)
                        .size(DETAIL_FONT_SIZE),
                    );
                }
                ReferenceMode::Bundle => self.bundle_picker(ui, ctx),
                ReferenceMode::Track => self.track_picker(ui, ctx),
            }
        });
    }

    fn reference_mode_pill(
        &mut self,
        ui: &mut egui::Ui,
        mode: ReferenceMode,
        label: &str,
        enabled: bool,
    ) {
        let selected = self.reference_mode == mode && enabled;
        let response = toggle_button(ui, label, selected, enabled);
        if !enabled {
            response.on_disabled_hover_text(REFERENCE_TRACK_LOCKED_HINT);
        } else if response.clicked() {
            self.reference_mode = mode;
            if mode == ReferenceMode::Bundle
                && self.signed_in()
                && self.collections.is_empty()
                && !self.collections_loading
            {
                self.load_collections(ui.ctx());
            }
        }
    }

    fn bundle_picker(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            if self.collections_loading {
                ui.label(
                    RichText::new("Loading reference bundles…")
                        .color(theme::CYAN)
                        .size(DETAIL_FONT_SIZE),
                );
            } else {
                let selected_label = self
                    .selected_collection
                    .as_ref()
                    .and_then(|slug| self.collections.iter().find(|item| item.slug == *slug))
                    .map(CollectionChoice::label)
                    .unwrap_or_else(|| "Choose a reference bundle".to_string());
                egui::ComboBox::from_id_salt("reference-bundle")
                    .selected_text(selected_label)
                    .width(ui.available_width() - 88.0)
                    .show_ui(ui, |ui| {
                        for item in &self.collections {
                            ui.selectable_value(
                                &mut self.selected_collection,
                                Some(item.slug.clone()),
                                item.label(),
                            );
                        }
                    });
            }
            if ui.button("Refresh").clicked() {
                self.load_collections(ctx);
            }
        });
        if let Some(err) = &self.collections_error {
            ui.label(
                RichText::new(err)
                    .color(theme::CRITICAL)
                    .size(DETAIL_FONT_SIZE),
            );
        } else if !self.collections_loading && self.collections.is_empty() {
            ui.label(
                RichText::new("No reference bundles are available yet.")
                    .color(theme::MUTED)
                    .size(DETAIL_FONT_SIZE),
            );
        }
    }

    fn track_picker(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.track_query)
                    .hint_text(muted_hint("Search title, artist, or album"))
                    .text_color(theme::TEXT)
                    .desired_width(280.0),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.button("Search").clicked() || enter {
                self.search_reference_tracks(ctx);
            }
        });
        if self.track_searching {
            ui.label(
                RichText::new("Searching reference tracks…")
                    .color(theme::CYAN)
                    .size(DETAIL_FONT_SIZE),
            );
        }
        if let Some(err) = &self.track_error {
            ui.label(
                RichText::new(err)
                    .color(theme::CRITICAL)
                    .size(DETAIL_FONT_SIZE),
            );
        }
        let mut picked = None;
        for track in &self.track_results {
            if ui
                .selectable_label(
                    self.selected_track
                        .as_ref()
                        .is_some_and(|selected| selected.id == track.id),
                    track.label(),
                )
                .clicked()
            {
                picked = Some(track.clone());
            }
        }
        if let Some(track) = picked {
            self.selected_track = Some(track);
        }
        if let Some(label) = self.selected_track.as_ref().map(TrackChoice::label) {
            let mut clear = false;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Selected: {label}"))
                        .color(theme::OK)
                        .size(DETAIL_FONT_SIZE),
                );
                if ui.button("Clear").clicked() {
                    clear = true;
                }
            });
            if clear {
                self.selected_track = None;
            }
        }
    }

    fn project_fields(&mut self, ui: &mut egui::Ui) {
        let column_width = section_column_width(ui);
        with_section_column(ui, |ui| {
            let label_width = project_label_width(ui);
            let field_width = (column_width - label_width - ui.spacing().item_spacing.x).max(0.0);
            egui::Grid::new("project-fields")
                .num_columns(2)
                .spacing([8.0, 8.0])
                .min_col_width(label_width)
                .show(ui, |ui| {
                    left_justified_label(ui, PROJECT_LABELS[0], label_width);
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.files.project_title)
                            .hint_text(muted_hint(PROJECT_TITLE_HINT))
                            .text_color(theme::TEXT)
                            .desired_width(field_width),
                    );
                    if response.changed() {
                        self.files.title_is_auto = false;
                    }
                    ui.end_row();
                    left_justified_label(ui, PROJECT_LABELS[1], label_width);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.files.revision_label)
                            .hint_text(muted_hint(REVISION_LABEL_HINT))
                            .text_color(theme::TEXT)
                            .desired_width(field_width),
                    );
                    ui.end_row();
                });
        });
        ui.add_space(REVISION_CHECKBOX_GAP);
        let save_local = ui.checkbox(
            &mut self.save_local_copy,
            RichText::new("Save local copy of analytics next to audio files")
                .size(DETAIL_FONT_SIZE),
        );
        if save_local.changed() {
            self.persist_gui_preferences();
        }
        let sync = ui
            .add_enabled_ui(self.signed_in(), |ui| {
                ui.checkbox(
                    &mut self.sync_enabled,
                    RichText::new("Sync analysis to RefBench account").size(DETAIL_FONT_SIZE),
                )
            })
            .inner;
        if sync.changed() {
            self.persist_gui_preferences();
        }
        if !self.signed_in() {
            ui.label(
                RichText::new(
                    "Sign in to sync. Local reports can still be written next to the mix.",
                )
                .color(theme::MUTED)
                .size(DETAIL_FONT_SIZE),
            );
        }
    }

    fn analyze_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let has_destination =
            has_analyze_destination(self.save_local_copy, self.signed_in(), self.sync_enabled);
        let enabled = can_start_analyze(self.files.main_mix.is_some(), &self.analyze)
            && !matches!(self.login, LoginState::Waiting)
            && has_destination;
        let label = if self.signed_in() && self.sync_enabled {
            ANALYZE_SYNC_LABEL
        } else {
            ANALYZE_LOCAL_LABEL
        };
        if primary_cta_button(ui, label, enabled).clicked() {
            self.start_analyze(ctx);
        }
        if !has_destination {
            ui.label(
                RichText::new(NO_OUTPUT_DESTINATION_HINT)
                    .color(theme::CRITICAL)
                    .size(DETAIL_FONT_SIZE),
            );
        }
    }

    fn progress_and_results(&mut self, ui: &mut egui::Ui) {
        let lossy_notice = self.lossy_notice();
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
                        if let Some(notice) = lossy_notice {
                            ui.add_space(6.0);
                            Self::amber_notice(ui, notice);
                            ui.add_space(6.0);
                        }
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
                        } else if !summary.json_path.is_empty() {
                            ui.label(
                                RichText::new("Saved locally. Analysis was not uploaded.")
                                    .color(theme::MUTED),
                            );
                        } else {
                            ui.label(
                                RichText::new("Analysis finished. Local copy was not saved.")
                                    .color(theme::MUTED),
                            );
                        }
                        if !summary.json_path.is_empty() {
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
                        }
                    });
            }
        }
        let _ = Sense::hover();
    }
}

/// egui 0.29 bakes `override_text_color` into hint galleys, so a plain `&str`
/// hint paints as bright entered text. An explicit muted color keeps placeholders
/// distinct; typed text still uses [`theme::TEXT`].
fn muted_hint(text: &'static str) -> RichText {
    RichText::new(text).color(theme::MUTED)
}

fn toggle_button(ui: &mut egui::Ui, label: &str, selected: bool, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        if selected && enabled {
            theme::apply_sky_button_visuals(ui.visuals_mut());
        }
        let text = RichText::new(label)
            .size(DETAIL_FONT_SIZE)
            .color(if selected && enabled {
                theme::SKY_TEXT
            } else if enabled {
                theme::TEXT
            } else {
                theme::MUTED
            });
        ui.add_enabled(enabled, egui::Button::new(text))
    })
    .inner
}

fn primary_cta_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        if enabled {
            theme::apply_sky_button_visuals(ui.visuals_mut());
            ui.add(egui::Button::new(
                RichText::new(label)
                    .color(theme::SKY_TEXT)
                    .size(theme::BUTTON_FONT_SIZE),
            ))
        } else {
            ui.add_enabled(
                false,
                egui::Button::new(
                    RichText::new(label)
                        .color(theme::CTA_DISABLED_TEXT)
                        .size(theme::BUTTON_FONT_SIZE),
                )
                .fill(theme::CTA_DISABLED_FILL)
                .stroke(egui::Stroke::new(1.0, theme::CTA_DISABLED_FILL)),
            )
        }
    })
    .inner
}

fn plan_chip(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let fill = Color32::from_rgba_unmultiplied(0xD4, 0xA0, 0x5A, 26);
        let stroke = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(0xD4, 0xA0, 0x5A, 115));
        let text = egui::Stroke::new(1.0, theme::AMBER);
        let rounding = egui::Rounding::same(theme::CHIP_CORNER_RADIUS);
        let visuals = ui.visuals_mut();
        for widget in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = stroke;
            widget.fg_stroke = text;
            widget.rounding = rounding;
            widget.expansion = 0.0;
        }
        ui.spacing_mut().button_padding =
            egui::vec2(theme::PLAN_CHIP_PAD_X, theme::PLAN_CHIP_PAD_Y);
        ui.add(
            egui::Button::new(
                RichText::new(label)
                    .color(theme::AMBER)
                    .size(theme::PLAN_CHIP_FONT_SIZE)
                    .strong(),
            )
            .rounding(rounding)
            .min_size(egui::vec2(theme::PLAN_CHIP_MIN_WIDTH, 24.0))
            .sense(Sense::hover()),
        )
    })
    .inner
}

fn sign_out_chip(ui: &mut egui::Ui) -> egui::Response {
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        let chip_rounding = egui::Rounding::same(theme::CHIP_CORNER_RADIUS);
        visuals.widgets.inactive.bg_fill = theme::SIGN_OUT_FILL;
        visuals.widgets.inactive.weak_bg_fill = theme::SIGN_OUT_FILL;
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, theme::SIGN_OUT_STROKE);
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, theme::SIGN_OUT_TEXT);
        visuals.widgets.inactive.rounding = chip_rounding;
        visuals.widgets.hovered.bg_fill = theme::SIGN_OUT_FILL;
        visuals.widgets.hovered.weak_bg_fill = theme::SIGN_OUT_FILL;
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, theme::AMBER);
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, theme::SIGN_OUT_TEXT);
        visuals.widgets.hovered.rounding = chip_rounding;
        visuals.widgets.active.bg_fill = theme::SIGN_OUT_FILL;
        visuals.widgets.active.weak_bg_fill = theme::SIGN_OUT_FILL;
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, theme::AMBER);
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, theme::SIGN_OUT_TEXT);
        visuals.widgets.active.rounding = chip_rounding;
        ui.add(
            egui::Button::new(
                RichText::new(SIGN_OUT_LABEL)
                    .color(theme::SIGN_OUT_TEXT)
                    .size(theme::BUTTON_FONT_SIZE),
            )
            .rounding(egui::Rounding::same(theme::CHIP_CORNER_RADIUS)),
        )
    })
    .inner
}

fn section_column_width(ui: &egui::Ui) -> f32 {
    ui.available_width().min(SECTION_CARD_WIDTH)
}

fn with_section_column<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = section_column_width(ui);
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            add_contents(ui)
        },
    )
    .inner
}

fn section_heading(ui: &mut egui::Ui, title: &str) {
    // `item_spacing` already sits between widgets, so subtract it from the
    // requested gap above each title. The gap below the title is the card spacing.
    ui.spacing_mut().item_spacing.y = DEFAULT_ITEM_SPACING_Y;
    ui.add_space((SECTION_HEADING_TOP_SPACE - DEFAULT_ITEM_SPACING_Y).max(0.0));
    ui.label(
        RichText::new(title)
            .font(theme::section_heading_font())
            .color(theme::SECTION_HEADING),
    );
    ui.spacing_mut().item_spacing.y = SECTION_HEADING_CARD_GAP;
}

fn section_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    with_section_column(ui, |ui| {
        egui::Frame::none()
            .fill(theme::PANEL)
            .stroke(egui::Stroke::new(1.0, theme::BORDER))
            .rounding(egui::Rounding::same(SECTION_CARD_RADIUS))
            .inner_margin(10.0)
            .show(ui, |ui| {
                // Frame paints from content min_rect, so expand to the column width
                // and keep wrapping labels inside that width.
                let inner_width = ui.available_width();
                ui.set_min_width(inner_width);
                ui.set_max_width(inner_width);
                add_contents(ui);
            });
    });
    ui.spacing_mut().item_spacing.y = DEFAULT_ITEM_SPACING_Y;
}

fn project_label_width(ui: &egui::Ui) -> f32 {
    let font = egui::FontId::proportional(DETAIL_FONT_SIZE);
    ui.ctx().fonts(|fonts| {
        PROJECT_LABELS
            .iter()
            .map(|label| {
                fonts
                    .layout_no_wrap((*label).to_string(), font.clone(), theme::TEXT)
                    .size()
                    .x
            })
            .fold(0.0_f32, f32::max)
    })
}

fn left_justified_label(ui: &mut egui::Ui, text: &str, width: f32) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 20.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.label(RichText::new(text).size(DETAIL_FONT_SIZE));
        },
    );
}

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
fn progress_label(progress: UpdateProgress) -> &'static str {
    match progress {
        UpdateProgress::Downloading => "Downloading update…",
        UpdateProgress::Verifying => "Verifying SHA-256…",
        UpdateProgress::Installing => "Installing and restarting…",
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: Option<f64>, unit: &str) {
    ui.label(RichText::new(label).color(theme::MUTED).small());
    match value {
        Some(value) => ui.label(format!("{value:.2} {unit}")),
        None => ui.label("n/a"),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_row_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 80.0),
            )),
            ..Default::default()
        }
    }

    #[test]
    fn section_spacing_adds_the_v1_0_7_vertical_gaps() {
        assert_eq!(SECTION_HEADING_TOP_SPACE, 31.0);
        assert_eq!(PROJECT_FIELDS_TOP_SPACE, 40.0);
        assert_eq!(SECTION_HEADING_TOP_SPACE - 21.0, 10.0);
        assert_eq!(PROJECT_FIELDS_TOP_SPACE - 26.0, 14.0);
    }

    #[test]
    fn disabled_primary_cta_fill_stays_distinct_from_enabled_sky() {
        assert_ne!(theme::CTA_DISABLED_FILL, theme::SKY);
        assert_ne!(theme::CTA_DISABLED_FILL, theme::SKY_HOVER);
        assert_ne!(theme::CTA_DISABLED_FILL, theme::SKY_ACTIVE);
        assert_ne!(theme::CTA_DISABLED_TEXT, theme::SKY_TEXT);
        assert_eq!(theme::CTA_DISABLED_FILL, Color32::from_rgb(0x1E, 0x3A, 0x5F));
        assert_eq!(theme::CTA_DISABLED_TEXT, Color32::from_rgb(0x94, 0xA3, 0xB8));
    }

    #[test]
    fn plan_chip_stays_a_compact_pill_in_the_right_to_left_header() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);

        let mut chip_rect = egui::Rect::NOTHING;
        let mut email_rect = egui::Rect::NOTHING;
        let email = "mixer@example.com";

        let _ = ctx.run(header_row_input(), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(800.0, 40.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new("RefBench")
                                    .font(theme::title_font())
                                    .color(theme::TEXT),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    chip_rect = plan_chip(ui, "Pro").rect;
                                    email_rect = ui
                                        .label(
                                            RichText::new(email)
                                                .color(theme::HEADER_EMAIL)
                                                .size(DETAIL_FONT_SIZE),
                                        )
                                        .rect;
                                },
                            );
                        },
                    );
                });
        });

        let chip_width = chip_rect.width();
        let chip_height = chip_rect.height();
        assert!(
            (50.0..=90.0).contains(&chip_width),
            "Pro chip width {chip_width} should stay a compact pill"
        );
        assert!(
            (24.0..=30.0).contains(&chip_height),
            "Pro chip height {chip_height} should stay near the 24 px pill"
        );
        assert!(
            chip_width > chip_height,
            "Pro chip {chip_width}×{chip_height} must stay wider than it is tall"
        );
        assert!(
            chip_width < 200.0,
            "Pro chip width {chip_width} must not expand across the 800 px header row"
        );
        assert!(
            email_rect.min.x >= 200.0,
            "email label min.x {} overlapped the RefBench logo (x < 200)",
            email_rect.min.x
        );
        assert!(
            email_rect.max.x <= chip_rect.min.x + 0.5,
            "email should sit on the right side next to the plan chip"
        );
        assert!(
            chip_rect.min.x > email_rect.max.x,
            "plan chip should sit to the right of the email in the header row"
        );
    }

    #[test]
    fn commercial_plan_chip_expands_with_padding_without_claiming_the_row() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);

        let mut pro_width = 0.0;
        let mut commercial_rect = egui::Rect::NOTHING;

        let _ = ctx.run(header_row_input(), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(800.0, 40.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            commercial_rect = plan_chip(ui, "Commercial / OEM").rect;
                            pro_width = plan_chip(ui, "Pro").rect.width();
                        },
                    );
                });
        });

        assert!(
            commercial_rect.width() > pro_width,
            "Commercial / OEM chip width {} should expand past Pro width {pro_width}",
            commercial_rect.width()
        );
        assert!(
            commercial_rect.width() < 400.0,
            "Commercial / OEM chip width {} must not claim the remaining header row",
            commercial_rect.width()
        );
        assert!(commercial_rect.width() > commercial_rect.height());
    }
}
