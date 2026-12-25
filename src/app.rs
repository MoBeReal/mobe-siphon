//! The window: menus, toolbar with progress and undo history, drop area, log,
//! and the Settings, About and confirmation windows. File work runs on a
//! background thread.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};

use crate::history::{self, HistoryEntry};
use crate::journal::Journal;
use crate::logfile::{self, LogFile};
use crate::preview::{Preview, PreviewRequest};
use crate::settings::{Settings, Theme};
use crate::single_instance::{self, Request};
use crate::suction::{
    self, DateFilter, Duplicates, Hooks, Kind, Options, Progress, Report, Scan, Stage, TypeFilter,
    default_categories,
};
use crate::update::{self, Outcome, Release};
use crate::{APP_NAME, StartArgs, WINDOW_ICON_PNG, decode_png};

const MAX_LOG_LINES: usize = 20_000;

/// Log lines look like `yyyy/MM/dd HH:mm:ss message`.
fn stamp(line: &str) -> String {
    format!(
        "{} {line}",
        chrono::Local::now().format("%Y/%m/%d %H:%M:%S")
    )
}

/// How a run or an undo ended, shown above the drop area.
pub struct RunResult {
    root: PathBuf,
    text: String,
    problems: usize,
    /// Its entry in the history, for the Undo button.
    history_id: Option<u64>,
}

/// "Update now" at work.
enum Updating {
    Downloading {
        done: Arc<AtomicU64>,
        size: u64,
        cancel: Arc<AtomicBool>,
    },
    /// Downloaded and checked; installed as soon as no job is running.
    Ready(PathBuf),
    Failed(String),
}

/// A big or risky run waiting for the user to say yes or no.
pub struct ConfirmRequest {
    root: PathBuf,
    scan: Scan,
    each_subfolder: bool,
    /// Why this folder should probably be left alone.
    warning: Option<String>,
    reply: Sender<bool>,
}

pub enum Msg {
    Log(Kind, String),
    /// One folder finished; its report is kept for undo. After that, the record
    /// that was written during the run can be deleted.
    Finished(Report, Option<PathBuf>),
    /// Something to show in the window about a folder.
    Result(RunResult),
    /// "Update now" has the new version, or didn't get it.
    Downloaded(Result<PathBuf, String>),
    /// An undo couldn't put everything back; this part goes back in the history.
    UndoLeft(HistoryEntry),
    Confirm(ConfirmRequest),
    /// What a run would do, for the user to approve.
    Preview(PreviewRequest),
    JobDone,
    /// A second launch handed over its folders.
    Remote(Request),
    // Sent by the tray icon (Windows only).
    #[cfg_attr(not(windows), allow(dead_code))]
    ShowWindow,
    #[cfg_attr(not(windows), allow(dead_code))]
    UndoLast,
    #[cfg_attr(not(windows), allow(dead_code))]
    Exit,
    /// Answer from GitHub; `manual` when asked for in the Help menu.
    Update {
        manual: bool,
        result: Result<Outcome, String>,
    },
}

/// Where the running job is. The worker thread updates it at every file; the
/// window reads it a few times a second.
#[derive(Default, Clone)]
struct JobStatus {
    progress: Progress,
    /// "Folder 2 of 3" when several were dropped together.
    folder: usize,
    folders: usize,
    /// Working out a preview: nothing is moved yet.
    preview: bool,
}

enum Job {
    Suction {
        folders: Vec<PathBuf>,
        options: Options,
        recycle: bool,
        confirm_over: Option<usize>,
        preview: bool,
        /// Keep a record during the run, so it can be undone after a crash.
        journal: bool,
    },
    Undo(HistoryEntry),
}

pub struct App {
    settings: Settings,
    log: Vec<(Kind, String)>,
    log_file: LogFile,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    busy: bool,
    queue: VecDeque<Job>,
    cancel: Arc<AtomicBool>,
    status: Arc<Mutex<JobStatus>>,
    confirm: Option<ConfirmRequest>,
    /// Shown instead of the drop area until it is answered.
    preview: Option<Preview>,
    /// How the last runs ended.
    results: Vec<RunResult>,
    updating: Option<Updating>,
    /// Name being typed in "Save as profile", while that is showing.
    new_profile: Option<String>,
    /// "Clear the undo history?" is showing.
    confirm_clear: bool,
    history: Vec<HistoryEntry>,
    /// The run being undone right now. It stays in the saved history until that
    /// is finished, in case the app is interrupted.
    undoing: Option<HistoryEntry>,
    selected: usize,
    show_settings: bool,
    show_about: bool,
    first_frame: bool,
    start_hidden: bool,
    quitting: bool,
    icon: Option<egui::TextureHandle>,
    /// A newer version to announce.
    update: Option<Release>,
    /// A short answer to "Check for updates" (up to date, error...).
    update_note: Option<String>,
    checking_update: bool,
    #[cfg(windows)]
    tray: Option<crate::tray::Tray>,
    #[cfg(windows)]
    context_menu: bool,
    /// The profiles that are in the Explorer menu.
    #[cfg(windows)]
    menu_profiles: Vec<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, args: StartArgs) -> Self {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value::<Settings>(s, eframe::APP_KEY))
            .unwrap_or_default()
            .upgrade();
        cc.egui_ctx.set_theme(settings.theme);
        set_readable_colors(&cc.egui_ctx);
        let (tx, rx) = channel();

        #[cfg(windows)]
        let tray = match crate::tray::Tray::new(&cc.egui_ctx, tx.clone()) {
            Ok(t) => Some(t),
            Err(e) => {
                let _ = tx.send(Msg::Log(
                    Kind::Error,
                    stamp(&format!("System tray is not available: {e}")),
                ));
                None
            }
        };

        let only_copy = args.listener.is_some();
        // Later launches (e.g. from the Explorer menu) send their folders here.
        if let Some(listener) = args.listener {
            let (tx, ctx) = (tx.clone(), cc.egui_ctx.clone());
            single_instance::serve(listener, move |request| {
                let _ = tx.send(Msg::Remote(request));
                ctx.request_repaint();
            });
        }

        let loaded = if settings.enable_undo {
            history::load(only_copy)
        } else {
            history::Loaded::default()
        };
        let mut app = Self {
            history: loaded.entries,
            undoing: None,
            settings,
            log: Vec::new(),
            log_file: LogFile::default(),
            tx,
            rx,
            busy: false,
            queue: VecDeque::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            status: Arc::default(),
            confirm: None,
            preview: None,
            results: Vec::new(),
            updating: None,
            new_profile: None,
            confirm_clear: false,
            selected: 0,
            show_settings: false,
            show_about: false,
            first_frame: true,
            start_hidden: false,
            quitting: false,
            icon: None,
            update: None,
            update_note: None,
            checking_update: false,
            #[cfg(windows)]
            tray,
            #[cfg(windows)]
            context_menu: crate::context_menu::is_registered(),
            #[cfg(windows)]
            menu_profiles: crate::context_menu::profiles(),
        };
        app.selected = app.history.len().saturating_sub(1);
        app.start_hidden = args.start_hidden && app.has_tray() && args.folders.is_empty();
        app.push(
            Kind::Info,
            "Ready. Drag & drop a folder, or click \"Select folder\".".into(),
        );
        for problem in loaded.problems {
            app.push(Kind::Error, format!("ERROR: {problem}"));
        }
        for note in args.notes.into_iter().chain(loaded.notes) {
            app.push(Kind::Info, note);
        }
        // The Explorer menu from before the rename pointed at the old .exe.
        #[cfg(windows)]
        match crate::context_menu::move_from_old_name() {
            Ok(true) => {
                app.context_menu = true;
                app.push(
                    Kind::Info,
                    "Explorer right-click menu updated to \"Pull files up with MoBe Siphon\"."
                        .into(),
                );
            }
            Ok(false) => {}
            Err(e) => app.push(
                Kind::Error,
                format!("ERROR: could not update the Explorer menu: {e}"),
            ),
        }
        app.update_tray();
        if !args.folders.is_empty() {
            app.enqueue_folders(&cc.egui_ctx, args.folders, args.profile);
        }
        app
    }

    fn has_tray(&self) -> bool {
        #[cfg(windows)]
        return self.tray.is_some();
        #[cfg(not(windows))]
        return false;
    }

    fn update_tray(&self) {
        #[cfg(windows)]
        if let Some(tray) = &self.tray {
            let last = self.history.last().filter(|_| self.settings.enable_undo);
            tray.set_undo(last.map(|h| {
                h.report
                    .root
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            }));
        }
    }

    /// Saves the history and refreshes the tray menu after it changed.
    /// Returns false if it couldn't be saved.
    fn history_changed(&mut self) -> bool {
        let saved = history::save(&mut self.history, self.undoing.as_ref());
        self.selected = self.history.len().saturating_sub(1);
        if let Err(e) = &saved {
            self.push(
                Kind::Error,
                format!("ERROR: could not save the undo history: {e}"),
            );
        }
        self.update_tray();
        saved.is_ok()
    }

    fn push(&mut self, kind: Kind, line: String) {
        self.push_stamped(kind, stamp(&line));
    }

    fn push_stamped(&mut self, kind: Kind, line: String) {
        let to_file = match kind {
            Kind::Error => self.settings.log_errors,
            Kind::Info | Kind::Moved | Kind::Removed => self.settings.log_moves,
        };
        if to_file {
            self.log_file.write(&line);
        }
        self.log.push((kind, line));
        if self.log.len() > MAX_LOG_LINES {
            let extra = self.log.len() - MAX_LOG_LINES;
            self.log.drain(..extra);
        }
    }

    /// `profile`: use this saved profile instead of the options in the window.
    fn enqueue_folders(
        &mut self,
        ctx: &egui::Context,
        folders: Vec<PathBuf>,
        profile: Option<String>,
    ) {
        if !self.busy {
            self.results.clear();
        }
        let mut s = self.settings.clone();
        let problem = match &profile {
            Some(name) if s.find_profile(name).is_none() => {
                Some(format!("there is no profile called \"{name}\""))
            }
            Some(name) => {
                s.use_profile(name);
                self.push(Kind::Info, format!("Using the profile \"{name}\"."));
                None
            }
            None => None,
        };
        let options = s.options();
        // Better nothing than a run with half of the filters.
        let problem = problem.or_else(|| {
            let e = options.filters.as_ref()?.problem()?;
            Some(format!("the filters can't be used: {e}"))
        });
        if let Some(problem) = problem {
            for root in folders {
                self.push(
                    Kind::Error,
                    format!("ERROR: {}: {problem}", suction::display(&root)),
                );
                self.results.push(RunResult {
                    root,
                    text: format!("not started: {problem}"),
                    problems: 1,
                    history_id: None,
                });
            }
            return;
        }
        let job = Job::Suction {
            folders,
            options,
            recycle: s.use_recycle_bin,
            confirm_over: s.confirm_large.then_some(s.confirm_over),
            preview: s.preview,
            journal: s.enable_undo,
        };
        self.queue.push_back(job);
        self.start_next(ctx);
    }

    /// Runs the next queued job on a worker thread so the window stays responsive.
    fn start_next(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        let Some(job) = self.queue.pop_front() else {
            return;
        };
        self.busy = true;
        let status = Arc::new(Mutex::new(JobStatus::default()));
        self.status = status.clone();
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let send = |m: Msg| {
                let _ = tx.send(m);
                ctx.request_repaint();
            };
            let mut log = |kind: Kind, line: String| send(Msg::Log(kind, stamp(&line)));
            let mut progress = |p: &Progress| {
                if let Ok(mut s) = status.lock() {
                    s.progress.clone_from(p);
                }
            };
            match job {
                Job::Suction {
                    folders,
                    options,
                    recycle,
                    confirm_over,
                    preview,
                    journal,
                } => {
                    let count = folders.len();
                    for (i, folder) in folders.into_iter().enumerate() {
                        if let Ok(mut s) = status.lock() {
                            (s.folder, s.folders, s.preview) = (i + 1, count, preview);
                        }
                        if cancel.load(Ordering::Relaxed) {
                            log(
                                Kind::Info,
                                format!("Canceled, not started: {}", suction::display(&folder)),
                            );
                            continue;
                        }
                        log(
                            Kind::Info,
                            format!("Folder Selected: {}", suction::display(&folder)),
                        );
                        let root = match suction::validate(&folder) {
                            Ok(root) => root,
                            Err(e) => {
                                log(Kind::Error, format!("ERROR: {e}"));
                                send(Msg::Result(RunResult {
                                    root: folder,
                                    text: format!("not started. {e}"),
                                    problems: 1,
                                    history_id: None,
                                }));
                                continue;
                            }
                        };
                        let mut hooks = Hooks {
                            log: &mut log,
                            progress: &mut progress,
                            cancel: &cancel,
                        };
                        let scan = suction::scan(&root, &options, &mut hooks);
                        let mut files = scan.files;
                        let warning = scan.special.as_ref().map(|s| s.warning());
                        if cancel.load(Ordering::Relaxed) {
                            log(
                                Kind::Info,
                                format!("Canceled, nothing moved: {}", suction::display(&root)),
                            );
                            continue;
                        }
                        let mut options = options.clone();
                        let mut prints = Default::default();
                        if preview {
                            let plan = suction::plan(
                                &root,
                                &options,
                                scan.files,
                                &mut Hooks {
                                    log: &mut log,
                                    progress: &mut progress,
                                    cancel: &cancel,
                                },
                            );
                            let mut answer = None;
                            if plan.items.is_empty() && !cancel.load(Ordering::Relaxed) {
                                let left = plan.filtered;
                                let nothing = Report {
                                    filtered: left,
                                    ..Default::default()
                                };
                                send(Msg::Result(RunResult {
                                    root: root.clone(),
                                    text: nothing.outcome(),
                                    problems: 0,
                                    history_id: None,
                                }));
                                log(
                                    Kind::Info,
                                    format!(
                                        "Preview: nothing to do in {} ({left} file(s) left out by the filters).",
                                        suction::display(&root)
                                    ),
                                );
                                continue;
                            } else if !cancel.load(Ordering::Relaxed) {
                                let (reply, wait) = channel();
                                send(Msg::Preview(PreviewRequest {
                                    root: root.clone(),
                                    each_subfolder: options.each_subfolder,
                                    items: plan.items,
                                    filtered: plan.filtered,
                                    warning,
                                    reply,
                                }));
                                answer = wait.recv().unwrap_or(None);
                            }
                            let Some(approved) = answer else {
                                log(
                                    Kind::Info,
                                    format!(
                                        "Preview canceled, nothing moved: {}",
                                        suction::display(&root)
                                    ),
                                );
                                continue;
                            };
                            files = approved.paths.iter().filter(|p| !p.is_dir()).count();
                            options.approved = Some(approved);
                            prints = plan.prints;
                            if let Ok(mut s) = status.lock() {
                                s.preview = false;
                            }
                        } else if warning.is_some()
                            || confirm_over.is_some_and(|limit| scan.files > limit)
                        {
                            let (reply, answer) = channel();
                            send(Msg::Confirm(ConfirmRequest {
                                root: root.clone(),
                                scan,
                                each_subfolder: options.each_subfolder,
                                warning,
                                reply,
                            }));
                            if !answer.recv().unwrap_or(false) {
                                log(
                                    Kind::Info,
                                    format!(
                                        "Not confirmed, nothing moved: {}",
                                        suction::display(&root)
                                    ),
                                );
                                continue;
                            }
                        }
                        let mut journal = if journal {
                            Journal::start(&history::journal_dir(), &root, options.each_subfolder)
                                .inspect_err(|e| {
                                    log(
                                        Kind::Error,
                                        format!(
                                            "ERROR: could not save an undo record during the run: {e}. \
                                             Undo will work once the run is finished, but not if it is interrupted."
                                        ),
                                    )
                                })
                                .ok()
                        } else {
                            None
                        };
                        let mut hooks = Hooks {
                            log: &mut log,
                            progress: &mut progress,
                            cancel: &cancel,
                        };
                        let report = if recycle {
                            suction::run_with(
                                &root,
                                &options,
                                files,
                                prints,
                                journal.as_mut(),
                                &mut suction::RecycleBin,
                                &mut hooks,
                            )
                        } else {
                            suction::run_with(
                                &root,
                                &options,
                                files,
                                prints,
                                journal.as_mut(),
                                &mut suction::DeletePermanently,
                                &mut hooks,
                            )
                        };
                        let record = journal.map(|j| j.path().to_path_buf());
                        send(Msg::Finished(report, record));
                    }
                }
                Job::Undo(entry) => {
                    let mut hooks = Hooks {
                        log: &mut log,
                        progress: &mut progress,
                        cancel: &cancel,
                    };
                    let result = suction::undo(&entry.report, &mut hooks);
                    let files = match result.put_back {
                        1 => "1 file put back".to_string(),
                        n => format!("{} files put back", group_digits(n)),
                    };
                    let word = if cancel.load(Ordering::Relaxed) {
                        "Undo canceled"
                    } else {
                        "Undo"
                    };
                    send(Msg::Result(RunResult {
                        root: entry.report.root.clone(),
                        text: format!("{word}: {files}"),
                        problems: result.errors,
                        history_id: None,
                    }));
                    if result.left.changed_anything() {
                        send(Msg::UndoLeft(HistoryEntry {
                            id: 0,
                            when: entry.when,
                            report: result.left,
                        }));
                    }
                }
            }
            send(Msg::JobDone);
        });
    }

    /// Stops the running job (what it did so far stays undoable) and drops queued ones.
    fn cancel_all(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if !self.queue.is_empty() {
            self.push(
                Kind::Info,
                format!("Canceled {} queued job(s).", self.queue.len()),
            );
            self.queue.clear();
        }
        if let Some(c) = self.confirm.take() {
            let _ = c.reply.send(false);
        }
        if let Some(p) = self.preview.take() {
            p.cancel();
        }
    }

    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Quits. A running job is stopped first, so that what it did is saved in
    /// the undo history; choosing Exit again quits without waiting for it.
    fn exit(&mut self, ctx: &egui::Context) {
        let first_time = !std::mem::replace(&mut self.quitting, true);
        self.cancel_all();
        if self.busy && first_time {
            self.push(
                Kind::Info,
                "Exiting as soon as the current file is finished…".into(),
            );
            return;
        }
        self.log_file.flush();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn pick_folder(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        match rfd::FileDialog::new()
            .set_title("Select a folder")
            .set_parent(frame)
            .pick_folder()
        {
            Some(folder) => self.enqueue_folders(ctx, vec![folder], None),
            None => self.push(Kind::Info, "Open command canceled.".into()),
        }
    }

    fn can_undo(&self) -> bool {
        self.settings.enable_undo && !self.busy && !self.history.is_empty()
    }

    fn undo(&mut self, ctx: &egui::Context, index: usize) {
        if self.can_undo() && index < self.history.len() {
            let entry = self.history.remove(index);
            let mut undoing = entry.clone();
            undoing.report.undoing = true;
            self.undoing = Some(undoing);
            self.results.clear();
            self.history_changed();
            self.queue.push_back(Job::Undo(entry));
            self.start_next(ctx);
        }
    }

    /// Drops one run from the history; its files stay where they are.
    fn forget(&mut self, index: usize) {
        if index < self.history.len() {
            let entry = self.history.remove(index);
            self.push(
                Kind::Info,
                format!("Removed from the history: {}", entry.label()),
            );
            self.history_changed();
        }
    }

    /// "Clear the undo history?" with Clear / Cancel.
    fn clear_history_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_clear {
            return;
        }
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("clear-history")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Clear the history?");
            ui.add_space(6.0);
            ui.label(format!(
                "The {} saved run(s) will be forgotten and can't be undone anymore. Your files are not changed.",
                self.history.len()
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Clear history").strong()).clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    answer = Some(false);
                }
            });
        });
        if let Some(yes) = answer {
            self.confirm_clear = false;
            if yes {
                let n = self.history.len();
                self.history.clear();
                self.history_changed();
                self.push(
                    Kind::Info,
                    format!("History cleared ({n} run(s) forgotten)."),
                );
            }
        }
    }

    fn apply_window_level(&self, ctx: &egui::Context) {
        let level = if self.settings.always_on_top {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
    }

    // ----- parts of the window -----

    fn menu_bar(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Select folder…").clicked() {
                    ui.close();
                    self.pick_folder(&ctx, frame);
                }
                if ui.button("Open log folder").clicked() {
                    logfile::open_folder(&logfile::log_dir());
                    ui.close();
                }
                ui.separator();
                if self.has_tray() && ui.button("Hide to tray").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    ui.close();
                }
                if ui.button("Exit").clicked() {
                    self.exit(&ctx);
                }
            });

            // Stays open while ticking boxes; closes on a click outside.
            let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            egui::containers::menu::MenuButton::new("Options").config(config).ui(ui, |ui| {
                let s = &mut self.settings;
                ui.horizontal(|ui| {
                    ui.label("Theme:");
                    let before = s.theme;
                    ui.selectable_value(&mut s.theme, Theme::Light, "Light");
                    ui.selectable_value(&mut s.theme, Theme::Dark, "Dark");
                    ui.selectable_value(&mut s.theme, Theme::System, "Follow Windows")
                        .on_hover_text("Uses the app mode from Windows Settings → Personalization → Colors.");
                    if s.theme != before {
                        ctx.set_theme(s.theme);
                    }
                });
                ui.separator();
                if ui.checkbox(&mut s.always_on_top, "Keep window on top").changed() {
                    self.apply_window_level(&ctx);
                }
                let s = &mut self.settings;
                ui.checkbox(&mut s.each_subfolder, "Pull up within each subfolder")
                    .on_hover_text(
                        "Keeps the first level of subfolders and pulls files up into those. For \
                         example, dropping Shows tidies up Season 1 and Season 2 separately.",
                    );
                ui.checkbox(&mut s.remove_empty_dirs, "Remove empty folders");
                ui.label("Duplicate files (same content as a file already there):")
                    .on_hover_text("Contents are compared by their BLAKE3 fingerprint, whatever the file names. Empty files are never duplicates.");
                ui.indent("duplicates", |ui| {
                    ui.radio_value(&mut s.duplicates, Duplicates::Keep, "Don't check");
                    ui.radio_value(&mut s.duplicates, Duplicates::Remove, "Remove the extra copies");
                    ui.radio_value(&mut s.duplicates, Duplicates::Mark, "Keep all, add _DUPLICATE to their names")
                        .on_hover_text("photo.jpg and its copies become photo_DUPLICATE.jpg, photo_DUPLICATE (1).jpg, …");
                });
                ui.checkbox(&mut s.use_recycle_bin, "Delete using the Recycle Bin").on_hover_text(
                    "When off, duplicates and empty folders are deleted for good and Undo can't bring duplicates back.",
                );
                ui.checkbox(&mut s.sort_enabled, "Sort files into folders by type");
                ui.checkbox(&mut s.preview, "Preview before moving")
                    .on_hover_text("Shows everything a run would do, so you can untick what you don't want.");
                ui.checkbox(&mut s.confirm_large, format!("Ask before moving more than {} files", s.confirm_over))
                    .on_hover_text("Change the number in \"More settings…\". Not asked when there is a preview.");
                ui.separator();
                if ui.checkbox(&mut s.enable_undo, "Enable Undo").changed() && !s.enable_undo {
                    self.history.clear();
                    self.history_changed();
                }
                let s = &mut self.settings;
                ui.checkbox(&mut s.exit_when_finished, "Exit when finished");
                ui.checkbox(&mut s.check_updates, "Check for updates at startup")
                    .on_hover_text("Once a day, asks GitHub whether a newer version is out. Nothing is installed without you.");
                #[cfg(windows)]
                {
                    let mut on = self.context_menu;
                    if ui
                        .checkbox(&mut on, "Add to Explorer right-click menu")
                        .on_hover_text("Right-click a folder → \"Pull files up with MoBe\". On Windows 11 it's under \"Show more options\".")
                        .changed()
                    {
                        let result = if on { crate::context_menu::register() } else { crate::context_menu::unregister() };
                        match result {
                            Ok(()) => {
                                self.context_menu = on;
                                self.menu_profiles = crate::context_menu::profiles();
                                let msg = if on { "Added to the Explorer right-click menu." } else { "Removed from the Explorer right-click menu." };
                                self.push(Kind::Info, msg.into());
                            }
                            Err(e) => self.push(Kind::Error, format!("ERROR: could not change the Explorer menu: {e}")),
                        }
                    }
                }
                ui.separator();
                if ui.button("More settings…").on_hover_text("Renaming, sorting, safety and log files").clicked() {
                    self.show_settings = true;
                    ui.close();
                }
            });

            ui.menu_button("Help", |ui| {
                let label = if self.checking_update { "Checking for updates…" } else { "Check for updates" };
                if ui.add_enabled(!self.checking_update, egui::Button::new(label)).clicked() {
                    self.check_for_updates(&ctx, true);
                    ui.close();
                }
                if ui.button("Project page on GitHub").clicked() {
                    logfile::open_url(&format!("https://github.com/{}", update::REPO));
                    ui.close();
                }
                ui.separator();
                if ui.button("About MoBe Siphon").clicked() {
                    self.show_about = true;
                    ui.close();
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Select folder…").clicked() {
                self.pick_folder(&ctx, frame);
            }
            self.profile_box(ui);
            ui.separator();

            let can_undo = self.can_undo();
            let off_tip = if self.busy {
                "Wait for the current job to finish"
            } else if self.settings.enable_undo {
                "Nothing to undo yet"
            } else {
                "Undo is turned off in Options"
            };
            let last_tip = self
                .history
                .last()
                .map(|h| format!("Undo {}", h.label()))
                .unwrap_or_default();
            if ui
                .add_enabled(can_undo, egui::Button::new("↩ Undo last"))
                .on_hover_text(last_tip)
                .on_disabled_hover_text(off_tip)
                .clicked()
            {
                self.undo(&ctx, self.history.len() - 1);
            }

            ui.label("History:");
            self.selected = self.selected.min(self.history.len().saturating_sub(1));
            let mut forget = None;
            let text = self
                .history
                .get(self.selected)
                .map(HistoryEntry::label)
                .unwrap_or_else(|| "(empty)".into());
            ui.add_enabled_ui(!self.history.is_empty(), |ui| {
                egui::ComboBox::from_id_salt("history")
                    .width(280.0)
                    .truncate()
                    .selected_text(text)
                    .show_ui(ui, |ui| {
                        for (i, h) in self.history.iter().enumerate().rev() {
                            ui.horizontal(|ui| {
                                if ui
                                    .small_button("✖")
                                    .on_hover_text("Remove from the history. Files are not changed; this run just can't be undone anymore.")
                                    .clicked()
                                {
                                    forget = Some(i);
                                }
                                ui.selectable_value(&mut self.selected, i, h.label());
                            });
                        }
                        ui.separator();
                        if ui.button("Clear history…").clicked() {
                            self.confirm_clear = true;
                        }
                    });
            });
            if let Some(i) = forget {
                self.forget(i);
            }
            let older = self.selected + 1 < self.history.len();
            let tip = if older {
                "Undo this run. Files that later runs moved again may not go back."
            } else {
                "Undo this run"
            };
            if ui
                .add_enabled(can_undo, egui::Button::new("Undo selected"))
                .on_hover_text(tip)
                .on_disabled_hover_text(off_tip)
                .clicked()
            {
                self.undo(&ctx, self.selected);
            }
        });
    }

    /// The strip under the toolbar while a job is running: what it is doing, how
    /// far along it is, and Cancel.
    fn progress_strip(&mut self, ui: &mut egui::Ui) {
        let status = self.status.lock().map(|s| s.clone()).unwrap_or_default();
        let p = &status.progress;
        let canceling = self.cancel.load(Ordering::Relaxed);

        let mut title = if canceling {
            "Stopping…".to_string()
        } else if self.confirm.is_some() {
            "Waiting for your answer".to_string()
        } else {
            let prefix = if status.preview { "Preview: " } else { "" };
            format!("{prefix}{}", stage_title(p.stage))
        };
        if status.folders > 1 {
            title += &format!("  (folder {} of {})", status.folder, status.folders);
        }
        if !self.queue.is_empty() {
            title += &format!("  +{} queued", self.queue.len());
        }

        ui.horizontal(|ui| {
            ui.strong(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!canceling, egui::Button::new("Cancel"))
                    .on_hover_text("Stop now. What was already done can be undone.")
                    .clicked()
                {
                    self.cancel_all();
                }
                ui.label(count_text(p));
            });
        });
        if p.total > 0 {
            ui.add(egui::ProgressBar::new(fraction(p)).desired_height(14.0));
        } else {
            // No total yet: a full, moving bar rather than a stuck empty one.
            ui.add(
                egui::ProgressBar::new(1.0)
                    .desired_height(14.0)
                    .animate(true),
            );
        }
        match p.read {
            // A big file gets its own bar: the main one only moves per file.
            Some((read, size)) if size >= BIG_FILE => {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(read as f32 / size as f32)
                            .desired_width(200.0)
                            .desired_height(8.0),
                    );
                    let text = format!(
                        "Reading {} of {}: {}",
                        size_text(read),
                        size_text(size),
                        p.file
                    );
                    ui.add(egui::Label::new(RichText::new(text).weak()).truncate());
                });
            }
            _ => {
                ui.add(egui::Label::new(RichText::new(&p.file).weak()).truncate());
            }
        }
    }

    /// How the last runs ended, with buttons to undo them or look at the folder.
    fn results_strip(&mut self, ui: &mut egui::Ui) {
        let (mut undo, mut close) = (None, false);
        egui::ScrollArea::vertical()
            .max_height(110.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, r) in self.results.iter().enumerate() {
                    let layout = egui::Layout::right_to_left(egui::Align::Center);
                    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                    ui.allocate_ui_with_layout(size, layout, |ui| {
                        // One button closes the whole strip.
                        let close_button = egui::Button::new("✖").small();
                        if ui
                            .add_visible(i == 0, close_button)
                            .on_hover_text("Hide")
                            .clicked()
                        {
                            close = true;
                        }
                        if r.root.is_dir() && ui.button("Open folder").clicked() {
                            logfile::open_folder(&r.root);
                        }
                        let entry = r
                            .history_id
                            .and_then(|id| self.history.iter().position(|h| h.id == id));
                        if let Some(index) = entry
                            && ui
                                .add_enabled(self.can_undo(), egui::Button::new("↩ Undo"))
                                .clicked()
                        {
                            undo = Some(index);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let v = ui.visuals();
                            let (mark, color) = if r.problems > 0 {
                                ("⚠", v.warn_fg_color)
                            } else {
                                ("✔", v.strong_text_color())
                            };
                            ui.label(RichText::new(mark).color(color));
                            let name = r.root.file_name().map_or_else(
                                || suction::display(&r.root),
                                |n| n.to_string_lossy().into_owned(),
                            );
                            let problems = match r.problems {
                                _ if r.history_id.is_none()
                                    && r.text.starts_with("not started") =>
                                {
                                    String::new()
                                }
                                0 => String::new(),
                                1 => " · 1 problem, see the log".into(),
                                n => format!(" · {} problems, see the log", group_digits(n)),
                            };
                            let text = format!("{name}: {}{problems}", r.text);
                            ui.add(egui::Label::new(RichText::new(&text).color(color)).truncate())
                                .on_hover_text(format!(
                                    "{}\n{}{problems}",
                                    suction::display(&r.root),
                                    r.text
                                ));
                        });
                    });
                }
            });
        if close {
            self.results.clear();
        }
        if let Some(index) = undo {
            self.undo(&ui.ctx().clone(), index);
        }
    }

    /// Keeps the profiles in the Explorer menu the same as the saved ones.
    #[cfg(windows)]
    fn sync_context_menu(&mut self) {
        if !self.context_menu {
            return;
        }
        let names: Vec<String> = self
            .settings
            .profiles
            .iter()
            .take(crate::context_menu::MAX_PROFILES)
            .map(|p| p.name.clone())
            .collect();
        if names == self.menu_profiles {
            return;
        }
        if let Err(e) = crate::context_menu::set_profiles(&names) {
            self.push(
                Kind::Error,
                format!("ERROR: could not update the profiles in the Explorer menu: {e}"),
            );
        }
        self.menu_profiles = names; // also after an error: don't try all the time
    }

    /// The list of profiles: pick, save, remove.
    fn profile_box(&mut self, ui: &mut egui::Ui) {
        let current = self
            .settings
            .current_profile()
            .map(|(n, changed)| (n.to_string(), changed));
        let text = match &current {
            Some((name, false)) => name.clone(),
            Some((name, true)) => format!("{name} (changed)"),
            None => "(none)".into(),
        };
        let (mut pick, mut remove, mut update) = (None, None, false);
        ui.label("Profile:").on_hover_text(
            "A saved set of options: duplicates, filters, renaming, sorting and so on.",
        );
        egui::ComboBox::from_id_salt("profile")
            .width(130.0)
            .truncate()
            .selected_text(text)
            .show_ui(ui, |ui| {
                for (i, p) in self.settings.profiles.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("✖")
                            .on_hover_text(
                                "Remove this profile. The current options stay as they are.",
                            )
                            .clicked()
                        {
                            remove = Some(i);
                        }
                        let on = current.as_ref().is_some_and(|(n, _)| *n == p.name);
                        if ui.selectable_label(on, &p.name).clicked() {
                            pick = Some(p.name.clone());
                        }
                    });
                }
                if !self.settings.profiles.is_empty() {
                    ui.separator();
                }
                if let Some((name, true)) = &current
                    && ui.button(format!("Save changes to \"{name}\"")).clicked()
                {
                    update = true;
                }
                if ui.button("Save current options as…").clicked() {
                    self.new_profile = Some(String::new());
                }
            });
        if let Some(name) = pick {
            self.settings.use_profile(&name);
            self.push(Kind::Info, format!("Profile: {name}"));
        }
        if let Some(i) = remove {
            let p = self.settings.profiles.remove(i);
            self.push(Kind::Info, format!("Profile removed: {}", p.name));
        }
        if update && let Some((name, _)) = current {
            self.settings.save_profile(&name);
            self.push(Kind::Info, format!("Profile saved: {name}"));
        }
    }

    /// Asks for the name of a new profile.
    fn new_profile_window(&mut self, ctx: &egui::Context) {
        let Some(name) = &mut self.new_profile else {
            return;
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("new-profile")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading("Save the current options as a profile");
            ui.add_space(6.0);
            let edit = egui::TextEdit::singleline(name).hint_text("Name, e.g. Photos").desired_width(f32::INFINITY);
            let response = ui.add(edit);
            if !response.has_focus() && !response.lost_focus() {
                response.request_focus();
            }
            let exists = self.settings.find_profile(name).is_some();
            ui.label(
                RichText::new(if exists {
                    "A profile with this name exists and will be replaced."
                } else {
                    "Includes duplicates, empty folders, filters, renaming, sorting and the preview."
                })
                .weak(),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ok = !name.trim().is_empty();
                let label = if exists { "Replace" } else { "Save" };
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(ok, egui::Button::new(RichText::new(label).strong())).clicked() || (ok && enter) {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    answer = Some(false);
                }
            });
        });
        if let Some(save) = answer {
            let name = self.new_profile.take().unwrap_or_default();
            if save {
                self.settings.save_profile(&name);
                self.push(Kind::Info, format!("Profile saved: {}", name.trim()));
            }
        }
    }

    /// The windows that can be open on top of the main one.
    fn windows(&mut self, ctx: &egui::Context) {
        if self.show_settings {
            self.settings_window(ctx);
        }
        if self.show_about {
            self.about_window(ctx);
        }
        self.confirm_window(ctx);
        self.clear_history_window(ctx);
        self.new_profile_window(ctx);
        self.update_window(ctx);
    }

    fn active_options_line(&self) -> String {
        let s = &self.settings;
        let mut on = Vec::new();
        if s.each_subfolder {
            on.push("within each subfolder");
        }
        match s.duplicates {
            Duplicates::Keep => {}
            Duplicates::Remove => on.push("remove duplicates"),
            Duplicates::Mark => on.push("mark duplicates"),
        }
        if s.remove_empty_dirs {
            on.push(if s.use_recycle_bin {
                "empty folders → Recycle Bin"
            } else {
                "delete empty folders"
            });
        }
        if !s.prefix.is_empty() || !s.suffix.is_empty() {
            on.push("rename");
        }
        if s.sort_enabled {
            on.push("sort by type");
        }
        if s.filter_enabled {
            on.push("filters");
        }
        if s.preview {
            on.push("preview first");
        }
        if s.exit_when_finished {
            on.push("exit when finished");
        }
        if on.is_empty() {
            String::new()
        } else {
            format!("On: {}", on.join(" · "))
        }
    }

    fn drop_area(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, hovering: bool) {
        let rect = ui.available_rect_before_wrap().shrink(4.0);
        let response = ui
            .allocate_rect(rect, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let v = ui.visuals();
        let (stroke, fill) = if hovering {
            (
                v.selection.stroke.color,
                v.selection.bg_fill.gamma_multiply(0.25),
            )
        } else if response.hovered() {
            (v.widgets.hovered.fg_stroke.color, v.faint_bg_color)
        } else {
            (v.weak_text_color(), Color32::TRANSPARENT)
        };
        let weak = v.weak_text_color();
        let painter = ui.painter();
        painter.rect(
            rect,
            12.0,
            fill,
            egui::Stroke::new(2.0, stroke),
            egui::StrokeKind::Inside,
        );
        let (title, hint) = if hovering {
            ("Release to pull the files up", String::new())
        } else {
            (
                "Drag & drop a folder here",
                "or click to choose one".to_string(),
            )
        };
        let c = rect.center();
        painter.text(
            c - egui::vec2(0.0, 14.0),
            egui::Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(22.0),
            stroke,
        );
        painter.text(
            c + egui::vec2(0.0, 14.0),
            egui::Align2::CENTER_CENTER,
            hint,
            egui::FontId::proportional(15.0),
            stroke,
        );
        let line = self.active_options_line();
        painter.text(
            rect.center_bottom() - egui::vec2(0.0, 14.0),
            egui::Align2::CENTER_BOTTOM,
            line,
            egui::FontId::proportional(13.0),
            weak,
        );
        if response.clicked() {
            self.pick_folder(&ui.ctx().clone(), frame);
        }
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong("Log");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Clear log").clicked() {
                    self.log.clear();
                }
                if ui.small_button("Open log folder").clicked() {
                    logfile::open_folder(&logfile::log_dir());
                }
            });
        });
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let v = ui.visuals().clone();
        egui::ScrollArea::both()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show_rows(ui, row_height, self.log.len(), |ui, rows| {
                for (kind, line) in &self.log[rows] {
                    let color = match kind {
                        Kind::Error => v.error_fg_color,
                        Kind::Removed => v.warn_fg_color,
                        Kind::Moved => v.text_color(),
                        Kind::Info => v.weak_text_color(),
                    };
                    ui.add(egui::Label::new(RichText::new(line).monospace().color(color)).extend());
                }
            });
    }

    /// "Move 1,240 files from 85 folders into …?"
    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(req) = &self.confirm else { return };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(if req.warning.is_some() {
                "Are you sure?"
            } else {
                "Big folder"
            });
            ui.add_space(6.0);
            if let Some(warning) = &req.warning {
                ui.colored_label(ui.visuals().error_fg_color, warning);
                ui.add_space(6.0);
            }
            ui.label(format!(
                "This will move {} files out of {} subfolders{}:",
                group_digits(req.scan.files),
                group_digits(req.scan.folders),
                if req.each_subfolder {
                    ", within each subfolder of"
                } else {
                    " into"
                }
            ));
            ui.label(RichText::new(suction::display(&req.root)).strong());
            ui.add_space(4.0);
            ui.label(RichText::new("You can undo it afterwards.").weak());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .button(
                        RichText::new(format!("Move {} files", group_digits(req.scan.files)))
                            .strong(),
                    )
                    .clicked()
                {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    answer = Some(false);
                }
            });
        });
        if let Some(yes) = answer
            && let Some(req) = self.confirm.take()
        {
            let _ = req.reply.send(yes);
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let height = (ctx.content_rect().height() - 90.0).max(200.0);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .min_scrolled_height(height)
                    .show(ui, |ui| {
                        let s = &mut self.settings;
                        ui.heading("Rename the files that are pulled up");
                        egui::Grid::new("rename")
                            .num_columns(2)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                ui.label("Add before the name:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut s.prefix)
                                        .hint_text("e.g. {folder} - ")
                                        .desired_width(220.0),
                                );
                                ui.end_row();
                                ui.label("Add after the name:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut s.suffix)
                                        .hint_text("e.g. _{n}")
                                        .desired_width(220.0),
                                );
                                ui.end_row();
                            });
                        ui.label(
                            RichText::new(
                                "{folder} = the folder the file came from   {n} = 001, 002, 003…",
                            )
                            .weak(),
                        );
                        let example = rename_example(&s.prefix, &s.suffix);
                        ui.label(format!("Example: Vacation\\IMG_1.jpg  →  {example}"));

                        ui.add_space(10.0);
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.heading("Sort by type");
                            ui.checkbox(
                                &mut s.sort_enabled,
                                "after pulling, move files into these folders",
                            );
                        });
                        ui.add_enabled_ui(s.sort_enabled, |ui| {
                            let mut remove = None;
                            egui::Grid::new("categories")
                                .num_columns(3)
                                .spacing([8.0, 4.0])
                                .show(ui, |ui| {
                                    ui.strong("Folder");
                                    ui.strong("File types");
                                    ui.end_row();
                                    for (i, c) in s.categories.iter_mut().enumerate() {
                                        ui.add_sized(
                                            [120.0, 20.0],
                                            egui::TextEdit::singleline(&mut c.folder),
                                        );
                                        ui.add_sized(
                                            [380.0, 20.0],
                                            egui::TextEdit::singleline(&mut c.extensions),
                                        );
                                        if ui.small_button("✖").on_hover_text("Remove").clicked()
                                        {
                                            remove = Some(i);
                                        }
                                        ui.end_row();
                                    }
                                });
                            if let Some(i) = remove {
                                s.categories.remove(i);
                            }
                            ui.horizontal(|ui| {
                                if ui.button("Add folder").clicked() {
                                    s.categories.push(suction::Category {
                                        folder: "New folder".into(),
                                        extensions: String::new(),
                                    });
                                }
                                if ui.button("Reset to defaults").clicked() {
                                    s.categories = default_categories();
                                }
                            });
                            ui.label(
                        RichText::new(
                            "These folders are left alone the next time you pull the same folder.",
                        )
                        .weak(),
                    );
                        });

                        ui.add_space(10.0);
                        ui.separator();
                        ui.heading("Safety");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut s.confirm_large, "Ask before moving more than");
                            ui.add_enabled(
                                s.confirm_large,
                                egui::DragValue::new(&mut s.confirm_over)
                                    .range(1..=1_000_000)
                                    .speed(10),
                            );
                            ui.label("files");
                        });

                        ui.add_space(10.0);
                        ui.separator();
                        ui.heading("Log files");
                        ui.checkbox(&mut s.log_moves, "Log moved and removed files");
                        ui.checkbox(&mut s.log_errors, "Log errors");
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(suction::display(&logfile::log_dir())).weak());
                            if ui.small_button("Open").clicked() {
                                logfile::open_folder(&logfile::log_dir());
                            }
                        });
                    });
            });
        self.show_settings = open;
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        let icon = self
            .icon
            .get_or_insert_with(|| {
                let (rgba, w, h) = decode_png(WINDOW_ICON_PNG);
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                ctx.load_texture("app-icon", image, egui::TextureOptions::LINEAR)
            })
            .clone();
        let mut open = self.show_about;
        egui::Window::new("About").open(&mut open).collapsible(false).resizable(false).min_width(480.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(&icon).fit_to_exact_size(egui::vec2(96.0, 96.0)));
                ui.vertical(|ui| {
                    ui.heading(APP_NAME);
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.add_space(6.0);
                    ui.label("Pulls every file out of a folder's subfolders and puts it in the folder itself.");
                });
            });
            ui.add_space(8.0);
            for line in [
                "Drag a folder onto the window, click to choose one, or right-click a folder in Explorer (turn this on in Options).",
                "Files with the same name get (1), (2)… added. Thumbs.db and desktop.ini are left behind.",
                "Undo puts everything back, including removed duplicates if they went to the Recycle Bin. The last 50 runs are kept, even after closing the app.",
                "Closing the window keeps the app in the system tray; use the tray icon's Exit to quit.",
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label("•");
                    ui.label(line);
                });
            }
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Logs and history: {}", suction::display(&logfile::data_dir()))).weak());
        });
        self.show_about = open;
    }
}

impl App {
    /// Asks GitHub for the latest version on a background thread.
    fn check_for_updates(&mut self, ctx: &egui::Context, manual: bool) {
        if self.checking_update {
            return;
        }
        self.checking_update = true;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Update {
                manual,
                result: update::check(),
            });
            ctx.request_repaint();
        });
    }

    fn update_finished(
        &mut self,
        ctx: &egui::Context,
        manual: bool,
        result: Result<Outcome, String>,
    ) {
        self.checking_update = false;
        match result {
            Ok(Outcome::Newer(release)) => {
                if manual || release.version != self.settings.skipped_version {
                    self.push(
                        Kind::Info,
                        format!(
                            "Version {} is available (you have {}).",
                            release.version,
                            update::CURRENT
                        ),
                    );
                    if manual {
                        self.show_window(ctx);
                    }
                    self.update = Some(release);
                }
            }
            Ok(Outcome::UpToDate { latest }) if manual => {
                self.update_note = Some(if latest == update::CURRENT {
                    format!("You have the latest version ({}).", update::CURRENT)
                } else {
                    format!(
                        "You have version {}; the latest release is {latest}.",
                        update::CURRENT
                    )
                });
            }
            Ok(Outcome::NoReleases) if manual => {
                self.update_note = Some(
                    "No releases were found on GitHub. Either none has been published yet, or the repository is private \
                     (the update check only works for public repositories)."
                        .into(),
                );
            }
            Err(e) if manual => {
                self.update_note = Some(format!("The update check didn't work: {e}"))
            }
            Err(e) => self.push(
                Kind::Info,
                format!("Automatic update check didn't work: {e}"),
            ),
            Ok(_) => {}
        }
    }

    /// "Version 0.5.0 is available" with the release notes.
    fn download_update(&mut self, ctx: &egui::Context, new: update::Installable) {
        let (done, cancel) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        self.updating = Some(Updating::Downloading {
            done: done.clone(),
            size: new.size,
            cancel: cancel.clone(),
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = std::env::current_exe()
                .map_err(|e| e.to_string())
                .and_then(|exe| update::download(&new, &exe, &done, &cancel));
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(Msg::Downloaded(result));
                ctx.request_repaint();
            }
        });
    }

    fn cancel_update(&mut self) {
        match &self.updating {
            Some(Updating::Downloading { cancel, .. }) => cancel.store(true, Ordering::Relaxed),
            Some(Updating::Ready(file)) => drop(std::fs::remove_file(file)),
            _ => {}
        }
        self.updating = None;
    }

    /// Replaces this .exe, starts the new version and quits.
    fn install_update(&mut self, ctx: &egui::Context, file: &std::path::Path) {
        let result = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| update::install(&exe, file, update::start_updated));
        match result {
            Ok(()) => {
                self.updating = None;
                self.exit(ctx);
            }
            Err(e) => {
                self.push(Kind::Error, format!("ERROR: the update didn't work: {e}"));
                self.updating = Some(Updating::Failed(e));
            }
        }
    }

    fn update_window(&mut self, ctx: &egui::Context) {
        if let Some(note) = &self.update_note {
            let mut close = false;
            egui::Modal::new(egui::Id::unique("update-note")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading("Check for updates");
                ui.add_space(6.0);
                ui.label(note);
                ui.add_space(10.0);
                if ui.button("OK").clicked()
                    || ui.input(|i| {
                        i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Enter)
                    })
                {
                    close = true;
                }
            });
            if close {
                self.update_note = None;
            }
        }

        let Some(release) = &self.update else { return };
        let installable = release.installable.as_ref().filter(|_| cfg!(windows));
        let mut open = true;
        let mut action = None;
        egui::Window::new("Update available").anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(format!("Version {} is available", release.version));
            ui.label(format!("You have version {}.", update::CURRENT));
            if release.title != format!("v{}", release.version) {
                ui.label(RichText::new(&release.title).strong());
            }
            if !release.notes.trim().is_empty() {
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    ui.label(plain_notes(&release.notes));
                });
            }
            ui.add_space(10.0);
            match &self.updating {
                Some(Updating::Downloading { done, size, .. }) => {
                    let done = done.load(Ordering::Relaxed);
                    let text = format!("Downloading: {} of {}", size_text(done), size_text(*size));
                    ui.add(egui::ProgressBar::new(done as f32 / *size as f32).text(text));
                    ctx.request_repaint_after(Duration::from_millis(100));
                    if ui.button("Cancel").clicked() {
                        action = Some("cancel");
                    }
                    return;
                }
                Some(Updating::Ready(_)) => {
                    ui.label("Downloaded. The app restarts as soon as the current job is finished.");
                    return;
                }
                Some(Updating::Failed(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("The update didn't work: {e}"));
                    ui.add_space(6.0);
                }
                None => {}
            }
            ui.horizontal(|ui| {
                if installable.is_some()
                    && ui
                        .button(RichText::new("Update now").strong())
                        .on_hover_text("Downloads the new version, puts it in place of this one and restarts the app")
                        .clicked()
                {
                    action = Some("install");
                }
                let failed = matches!(self.updating, Some(Updating::Failed(_)));
                if installable.is_some() && !failed {
                    return;
                }
                let download = ui.add_enabled(release.download_url.is_some(), egui::Button::new(RichText::new("Download").strong()));
                if download.on_hover_text("Downloads the new .exe in your browser").on_disabled_hover_text("No .exe is attached to this release").clicked() {
                    action = Some("download");
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Release page").clicked() {
                    action = Some("page");
                }
                if ui.button("Skip this version").on_hover_text("Don't announce this version again").clicked() {
                    action = Some("skip");
                }
                if ui.button("Later").clicked() {
                    action = Some("later");
                }
            });
            if installable.is_none() {
                ui.add_space(4.0);
                ui.label(RichText::new("Close the app (tray icon → Exit) and replace the old .exe with the new one.").weak());
            }
        });
        match action {
            Some("install") => {
                if let Some(new) = installable.cloned() {
                    self.download_update(ctx, new);
                }
            }
            Some("cancel") => self.cancel_update(),
            Some("download") => {
                if let Some(url) = &release.download_url {
                    logfile::open_url(url);
                }
            }
            Some("page") => logfile::open_url(&release.page_url),
            Some("skip") => {
                self.updating = None;
                self.settings.skipped_version = release.version.clone();
                self.update = None;
            }
            Some(_) => {
                self.update = None;
                self.updating = None;
            }
            None if !open => {
                self.cancel_update();
                self.update = None;
            }
            None => {}
        }
    }
}

/// Release notes are written in Markdown; show them as plain text.
fn plain_notes(md: &str) -> String {
    let lines = md.trim().lines().map(|line| {
        let line = line.trim_end().replace("**", "").replace('`', "");
        let text = line.trim_start();
        if text.starts_with('#') {
            text.trim_start_matches('#').trim().to_string()
        } else if let Some(item) = text.strip_prefix("- ").or_else(|| text.strip_prefix("* ")) {
            format!("• {item}")
        } else {
            line
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// egui's own secondary and warning colors are too faint for the log,
/// especially on a light background.
fn set_readable_colors(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.visuals.weak_text_color = Some(Color32::from_gray(95));
        style.visuals.warn_fg_color = Color32::from_rgb(165, 80, 0);
        style.visuals.error_fg_color = Color32::from_rgb(200, 0, 0);
    });
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals.weak_text_color = Some(Color32::from_gray(150));
        style.visuals.error_fg_color = Color32::from_rgb(255, 100, 100);
    });
}

/// The filters, under the toolbar: one line while they are off, two when on.
fn filter_strip(ui: &mut egui::Ui, s: &mut Settings) {
    let f = &mut s.filters;
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut s.filter_enabled, "Filters")
            .on_hover_text("Only pull up some of the files. The others stay in their folders.");
        if !s.filter_enabled {
            ui.label(RichText::new("off: all files are pulled up").weak());
            return;
        }
        ui.separator();
        ui.radio_value(&mut f.types, TypeFilter::All, "All types");
        ui.radio_value(&mut f.types, TypeFilter::Only, "Only these:");
        ui.radio_value(&mut f.types, TypeFilter::Skip, "All except:");
        ui.add_enabled_ui(f.types != TypeFilter::All, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut f.extensions)
                    .hint_text("File types, e.g. mp4, mkv, srt")
                    .desired_width(300.0),
            );
            ui.menu_button("Add…", |ui| {
                for c in &s.categories {
                    if ui.button(&c.folder).on_hover_text(&c.extensions).clicked() {
                        if !f.extensions.trim().is_empty() {
                            f.extensions += ", ";
                        }
                        f.extensions += &c.extensions;
                    }
                }
            })
            .response
            .on_hover_text("Adds a whole group of types, such as Images or Movies");
        });
    });
    if !s.filter_enabled {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (label, mb) in [
            ("Skip files smaller than", &mut f.min_mb),
            ("or larger than", &mut f.max_mb),
        ] {
            ui.label(label);
            let size = egui::DragValue::new(mb)
                .range(0.0..=1_000_000.0)
                .speed(1.0)
                .max_decimals(2)
                .custom_formatter(|n, _| {
                    if n > 0.0 {
                        format!("{n} MB")
                    } else {
                        "no limit".into()
                    }
                })
                .custom_parser(|t| t.to_lowercase().replace("mb", "").trim().parse().ok());
            ui.add(size)
                .on_hover_text("Click to type a size in MB, or drag. 0 means no limit.");
        }
        ui.separator();
        ui.label("Leave these folders alone:");
        ui.add(
            egui::TextEdit::singleline(&mut f.skip_folders)
                .hint_text("e.g. Sample, Extras")
                .desired_width(260.0),
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Names:");
        ui.radio_value(&mut f.by_name, TypeFilter::All, "all");
        ui.radio_value(&mut f.by_name, TypeFilter::Only, "only");
        ui.radio_value(&mut f.by_name, TypeFilter::Skip, "all except");
        ui.add_enabled(
            f.by_name != TypeFilter::All,
            egui::TextEdit::singleline(&mut f.names)
                .hint_text("e.g. sample, IMG_*.jpg")
                .desired_width(180.0),
        )
        .on_hover_text(
            "Separate names with commas. * stands for any text and ? for one character. \
             Without them, the text can be anywhere in the name.",
        );
        ui.separator();
        ui.label("Last changed:");
        egui::ComboBox::from_id_salt("dates")
            .width(150.0)
            .selected_text(date_filter_text(f.dates))
            .show_ui(ui, |ui| {
                for d in [
                    DateFilter::Any,
                    DateFilter::Newer,
                    DateFilter::Older,
                    DateFilter::Between,
                ] {
                    ui.selectable_value(&mut f.dates, d, date_filter_text(d));
                }
            });
        match f.dates {
            DateFilter::Any => {}
            DateFilter::Newer | DateFilter::Older => {
                f.days = f.days.max(1);
                ui.add(egui::DragValue::new(&mut f.days).range(1..=36_500));
                ui.label("days");
            }
            DateFilter::Between => {
                for (day, hint) in [
                    (&mut f.from, "from 2026-01-01"),
                    (&mut f.to, "to 2026-12-31"),
                ] {
                    let color = suction::parse_day(day)
                        .is_err()
                        .then(|| ui.visuals().error_fg_color);
                    ui.add(
                        egui::TextEdit::singleline(day)
                            .hint_text(hint)
                            .text_color_opt(color)
                            .desired_width(105.0),
                    )
                    .on_hover_text("Year-month-day. Leave empty for no limit.");
                }
            }
        }
    });
    if let Some(problem) = f.problem() {
        ui.colored_label(ui.visuals().error_fg_color, format!("Filters: {problem}"));
    }
}

fn date_filter_text(d: DateFilter) -> &'static str {
    match d {
        DateFilter::Any => "any time",
        DateFilter::Newer => "in the last",
        DateFilter::Older => "not in the last",
        DateFilter::Between => "between",
    }
}

/// What IMG_1.jpg from the Vacation folder would be called.
fn rename_example(prefix: &str, suffix: &str) -> String {
    let fill =
        |t: &str| suction::clean_chars(&t.replace("{folder}", "Vacation").replace("{n}", "001"));
    format!("{}IMG_1{}.jpg", fill(prefix), fill(suffix))
}

/// Files from this size on show how much of them has been read.
const BIG_FILE: u64 = 20_000_000;

fn stage_title(stage: Stage) -> &'static str {
    match stage {
        Stage::Counting => "Counting files",
        Stage::Checking => "Checking files already in the folder",
        Stage::Moving => "Moving files up",
        Stage::Sorting => "Sorting files by type",
        Stage::PuttingBack => "Undo: putting files back",
        Stage::Restoring => "Undo: restoring from the Recycle Bin",
    }
}

fn count_text(p: &Progress) -> String {
    if p.total == 0 {
        return format!("{} found", group_digits(p.done));
    }
    format!(
        "{} of {} files ({}%)",
        group_digits(p.done),
        group_digits(p.total),
        (fraction(p) * 100.0) as u32
    )
}

/// 0 to 1. Never past the end, even if files were added after the count.
fn fraction(p: &Progress) -> f32 {
    (p.done as f32 / p.total.max(1) as f32).min(1.0)
}

/// 1_500_000_000 -> "1.5 GB"
fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes / 1_000_000)
    }
}

/// 1240 -> "1,240"
pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl eframe::App for App {
    /// Runs even while the window is hidden in the tray.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.first_frame) {
            self.apply_window_level(ctx);
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            if self.settings.check_updates && self.settings.last_update_check != today {
                self.settings.last_update_check = today;
                self.check_for_updates(ctx, false);
            }
            if self.start_hidden {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }

        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Log(kind, line) => self.push_stamped(kind, line),
                Msg::Confirm(req) => {
                    if self.cancel.load(Ordering::Relaxed) {
                        let _ = req.reply.send(false);
                    } else {
                        self.show_window(ctx);
                        self.confirm = Some(req);
                    }
                }
                Msg::Preview(request) => {
                    if self.cancel.load(Ordering::Relaxed) {
                        let _ = request.reply.send(None);
                    } else {
                        self.show_window(ctx);
                        self.show_settings = false; // it would cover the preview
                        self.preview = Some(Preview::new(request));
                    }
                }
                Msg::UndoLeft(entry) => {
                    self.undoing = None;
                    self.history.push(entry);
                    // Back in its place by date ("YYYY-MM-DD HH:MM" sorts in time order).
                    self.history.sort_by(|a, b| a.when.cmp(&b.when));
                    self.history_changed();
                }
                Msg::Result(result) => self.results.push(result),
                Msg::Downloaded(result) => {
                    // Not if it was canceled in the meantime.
                    if matches!(self.updating, Some(Updating::Downloading { .. })) {
                        self.updating = Some(match result {
                            Ok(file) => Updating::Ready(file),
                            Err(e) => Updating::Failed(e),
                        });
                    }
                }
                Msg::Finished(report, record) => {
                    let mut saved = true;
                    let mut result = RunResult {
                        root: report.root.clone(),
                        text: report.outcome(),
                        problems: report.errors,
                        history_id: None,
                    };
                    let undoable = self.settings.enable_undo && report.changed_anything();
                    let entry = undoable.then(|| HistoryEntry::new(report));
                    result.history_id = entry.as_ref().map(|e| e.id);
                    self.results.push(result);
                    if let Some(entry) = entry {
                        self.history.push(entry);
                        saved = self.history_changed();
                    }
                    if let Some(record) = record.filter(|_| saved) {
                        let _ = std::fs::remove_file(record);
                    }
                }
                Msg::JobDone => {
                    if self.undoing.take().is_some() {
                        self.history_changed();
                    }
                    self.busy = false;
                    self.log_file.flush();
                    self.start_next(ctx);
                    if !self.busy && (self.quitting || self.settings.exit_when_finished) {
                        self.exit(ctx);
                    }
                }
                Msg::Remote(request) => {
                    if request.show || !request.folders.is_empty() {
                        self.show_window(ctx);
                    }
                    if !request.folders.is_empty() {
                        self.enqueue_folders(
                            ctx,
                            request.folders.into_iter().map(PathBuf::from).collect(),
                            request.profile,
                        );
                    }
                }
                Msg::ShowWindow => self.show_window(ctx),
                Msg::UndoLast => {
                    if self.can_undo() {
                        self.show_window(ctx);
                        self.undo(ctx, self.history.len() - 1);
                    }
                }
                Msg::Exit => self.exit(ctx),
                Msg::Update { manual, result } => self.update_finished(ctx, manual, result),
            }
        }

        if !self.busy
            && self.queue.is_empty()
            && !self.quitting
            && let Some(Updating::Ready(file)) = &self.updating
        {
            let file = file.clone();
            self.install_update(ctx, &file);
        }
        #[cfg(windows)]
        self.sync_context_menu();

        // Closing the window hides it to the tray instead of quitting. Without a
        // tray icon it quits, after stopping a running job.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            if self.has_tray() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else if self.busy {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.exit(ctx);
            }
        }

        // The worker doesn't wake the window at every file; look regularly instead.
        if self.busy && self.preview.is_none() {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Folders dropped anywhere on the window.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            let (folders, others): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|p| p.is_dir());
            for f in others {
                self.push(
                    Kind::Info,
                    format!("Not a folder, ignored: {}", suction::display(&f)),
                );
            }
            if !folders.is_empty() {
                self.enqueue_folders(&ctx, folders, None);
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui, frame));
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(5.0);
            self.toolbar(ui, frame);
            ui.add_space(5.0);
        });
        if let Some(preview) = &mut self.preview {
            // The preview gets all the room there is.
            let mut done = false;
            egui::CentralPanel::default_margins().show(ui, |ui| done = preview.show(ui));
            if done {
                self.preview = None;
            }
            self.windows(&ctx);
            return;
        }
        egui::Panel::top("filters").show(ui, |ui| {
            ui.add_space(4.0);
            filter_strip(ui, &mut self.settings);
            ui.add_space(4.0);
        });
        if self.busy {
            egui::Panel::top("progress").show(ui, |ui| {
                ui.add_space(5.0);
                self.progress_strip(ui);
                ui.add_space(5.0);
            });
        }
        if !self.results.is_empty() {
            egui::Panel::top("results").show(ui, |ui| {
                ui.add_space(5.0);
                self.results_strip(ui);
                ui.add_space(5.0);
            });
        }
        egui::Panel::bottom("log")
            .resizable(true)
            .default_size(200.0)
            .min_size(80.0)
            .show(ui, |ui| self.log_panel(ui));
        egui::CentralPanel::default_margins().show(ui, |ui| self.drop_area(ui, frame, hovering));

        self.windows(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notes_become_plain_text() {
        assert_eq!(
            super::plain_notes("## What's new\n- **Faster** check\n"),
            "What's new\n• Faster check"
        );
    }

    #[test]
    fn progress_texts() {
        use super::*;
        let p = |done, total| Progress {
            done,
            total,
            ..Default::default()
        };
        assert_eq!(count_text(&p(1240, 0)), "1,240 found");
        assert_eq!(count_text(&p(1500, 30_000)), "1,500 of 30,000 files (5%)");
        assert_eq!(fraction(&p(12, 10)), 1.0);
        assert_eq!(size_text(1_500_000_000), "1.5 GB");
        assert_eq!(size_text(25_400_000), "25 MB");
    }

    #[test]
    fn groups_digits() {
        assert_eq!(super::group_digits(7), "7");
        assert_eq!(super::group_digits(1240), "1,240");
        assert_eq!(super::group_digits(1234567), "1,234,567");
    }
}
