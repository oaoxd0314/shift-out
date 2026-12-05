//! shift-out desktop: scan, inspect junk, review and run a cleanup, show history.
//! Rendering only lives in this file and the `*_view` modules; the logic is in
//! `session`, `progress`, `quick_select`, `junk_layout`, `explore` and `sunburst`, and every
//! decision they make is the core's (`shift_out_core::app`).

mod analyzer_view;
mod explore;
mod format;
mod history_view;
mod junk_layout;
mod junk_view;
mod progress;
mod quick_select;
mod session;
mod settings_view;
mod sunburst;
mod ui;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    AnyElement, App, Application, Bounds, Context, Div, FocusHandle, KeyDownEvent,
    PathPromptOptions, TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    rgb, size,
};
use shift_out_core::app::{self, Category, DataPaths, Rules, ScanSource, Usage};
use shift_out_core::model::{CleanupProgress, FileTree, NodeId, ScanProgress};
use shift_out_core::platform::macos::MacOs;
use shift_out_core::platform::{DiskUsage, Platform};
use shift_out_core::scanner::ScanOptions;
use shift_out_core::storage::HistoryEntry;

use explore::Explorer;
use format::human;
use session::Session;
use ui::Button;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Analyzer,
    Junk,
    History,
    Settings,
}

pub(crate) struct Running {
    generation: u64,
    root: PathBuf,
    started: Instant,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<ScanProgress>>>,
    /// Set by the worker once the disk is walked and junk detection has started.
    detecting: Arc<AtomicBool>,
}

/// The slot the removal worker writes its progress to. The window reads it when it repaints.
type RemovalProgress = Arc<Mutex<Option<CleanupProgress>>>;

struct ShiftOut {
    home: PathBuf,
    /// Where the history, the rules file and the saved scans are.
    paths: DataPaths,
    /// Generation of the saved-scan lookup in flight, if any.
    loading: Option<u64>,
    view: View,
    /// Scan root shown in the header; the next Scan/Rescan uses it.
    root: PathBuf,
    usage: Option<DiskUsage>,
    running: Option<Running>,
    generation: u64,
    session: Option<Session>,
    /// Analyzer: the included categories and the directory on screen, with its cached chart
    /// layout and rows. Each scan put on screen gets a new one.
    explorer: Option<Explorer>,
    /// Analyzer: the chart segment under the pointer.
    hovered: Option<usize>,
    /// Analyzer: the first-ring segment of the list row under the pointer.
    hovered_row: Option<usize>,
    /// Analyzer: category breakdown of the current scan.
    categories: Vec<Usage>,
    /// Junk Inspector: candidate shown in the side panel.
    focused: Option<usize>,
    /// Junk Inspector: the Filters dialog is open. View state, not a stage of the cleanup.
    filters_open: bool,
    history: Vec<HistoryEntry>,
    /// The user's rules file as Settings shows it before there is a scan. A session reads
    /// the file itself and carries its own.
    rules: Rules,
    message: Option<String>,
    /// Junk Inspector: progress of the removal in flight, if any.
    removal: Option<RemovalProgress>,
    /// Focus of the window's root, so that Escape reaches the dialog that is open.
    focus: FocusHandle,
}

impl ShiftOut {
    fn new(cx: &mut Context<Self>) -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()));
        let paths = DataPaths::for_home(&home);
        ShiftOut {
            loading: None,
            usage: MacOs.disk_usage(&home).ok(),
            rules: Rules::load(&paths.rules_file),
            paths,
            root: home.clone(),
            home,
            view: View::Analyzer,
            running: None,
            generation: 0,
            session: None,
            explorer: None,
            hovered: None,
            hovered_row: None,
            categories: Vec::new(),
            focused: None,
            filters_open: false,
            history: Vec::new(),
            message: None,
            removal: None,
            focus: cx.focus_handle(),
        }
    }

    /// Shows the saved scan of `root` if there is one. Without one, scans only when
    /// `scan_if_missing` (the user picked this root); at launch the app waits for the button.
    fn open_root(&mut self, root: PathBuf, scan_if_missing: bool, cx: &mut Context<Self>) {
        if self.running.is_some() || self.busy() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.loading = Some(generation);
        let (home, paths) = (self.home.clone(), self.paths.clone());
        let task_root = root.clone();
        // Reading the saved scan and detecting junk in it run on the thread pool.
        let load = cx.background_executor().spawn(async move {
            prune_saved_scans_once(&paths);
            let saved = app::load_saved_scan(&paths, &task_root)?;
            Some(Session::new(home, task_root, paths, saved))
        });
        cx.spawn(async move |this, cx| {
            let opened = load.await;
            this.update(cx, |this, cx| {
                // An explicit scan started meanwhile wins, and so does a cleanup run.
                if this.loading != Some(generation) || this.busy() {
                    return;
                }
                this.loading = None;
                match opened {
                    Some(session) => {
                        this.message = None;
                        this.root = session.root.clone();
                        this.show_session(session);
                    }
                    None if scan_if_missing => this.start_scan(root, cx),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// True while a cleanup run is on screen: removing, updating the scan or rescanning, and
    /// finding junk. Nothing else that replaces the session or changes the rules may start
    /// meanwhile.
    pub(crate) fn busy(&self) -> bool {
        self.session.as_ref().is_some_and(Session::is_busy)
    }

    /// True while items are being removed. The window cannot be closed meanwhile.
    pub(crate) fn removing(&self) -> bool {
        self.session.as_ref().is_some_and(Session::is_removing)
    }

    /// Scan and Rescan. Refused while a scan or a cleanup run is in progress.
    fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.running.is_some() || self.busy() {
            return;
        }
        self.scan(root, cx);
    }

    /// Scans `root` in the background and puts the result on screen. The callers decide
    /// whether a scan may start: `start_scan`, and a cleanup run when the core asks for a
    /// fresh scan.
    pub(crate) fn scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        self.loading = None;
        self.generation += 1;
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(None));
        let detecting = Arc::new(AtomicBool::new(false));
        self.message = None;
        self.usage = MacOs.disk_usage(&root).ok();
        self.root = root.clone();
        self.running = Some(Running {
            generation,
            root: root.clone(),
            started: Instant::now(),
            cancel: cancel.clone(),
            progress: progress.clone(),
            detecting: detecting.clone(),
        });

        // The scan, saving it for the next launch and junk detection run on the thread pool.
        let (home, paths) = (self.home.clone(), self.paths.clone());
        let scan = cx.background_executor().spawn(async move {
            let mut on_progress = |p: ScanProgress| *progress.lock().unwrap() = Some(p);
            let options = ScanOptions::default();
            prune_saved_scans_once(&paths);
            // `None` when the scan was cancelled: there is nothing to show or save.
            let scan = app::scan(
                &paths,
                &root,
                ScanSource::Fresh,
                &options,
                &cancel,
                &mut on_progress,
            )?;
            detecting.store(true, Ordering::Relaxed);
            Some(Session::new(home, root, paths, scan))
        });
        cx.spawn(async move |this, cx| {
            let session = scan.await;
            this.update(cx, |this, cx| this.finish_scan(generation, session, cx))
                .ok();
        })
        .detach();
        // Progress is read from the shared slot a few times a second, not pushed per entry.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let still_running = this.update(cx, |this, cx| {
                    cx.notify();
                    let running = this.running.as_ref();
                    let running = running.filter(|r| r.generation == generation);
                    // The rescan step of a cleanup run moves on to its last step.
                    if running.is_some_and(|r| r.detecting.load(Ordering::Relaxed))
                        && let Some(session) = &mut this.session
                    {
                        session.finding_junk();
                    }
                    running.is_some()
                });
                if !still_running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// A cancelled scan yields nothing; what was on screen before it started (the previous
    /// scan or the empty state) stays, with a notice.
    fn cancel_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = self.running.take() {
            running.cancel.store(true, Ordering::Relaxed);
            self.scan_cancelled();
            cx.notify();
        }
    }

    fn scan_cancelled(&mut self) {
        if let Some(session) = &mut self.session {
            self.root = session.root.clone();
            // The rescan of a cleanup run: back to the list, which stays out of date.
            session.rescan_stopped();
        }
        self.usage = MacOs.disk_usage(&self.root).ok();
        self.message = Some("Scan cancelled.".to_string());
    }

    fn finish_scan(&mut self, generation: u64, session: Option<Session>, cx: &mut Context<Self>) {
        if self
            .running
            .as_ref()
            .is_none_or(|r| r.generation != generation)
        {
            return;
        }
        self.running = None;
        match session {
            Some(session) => self.show_session(session),
            None => self.scan_cancelled(),
        }
        cx.notify();
    }

    /// Puts a session on screen, whether it was just scanned, loaded from the saved scan or
    /// updated after a cleanup.
    pub(crate) fn show_session(&mut self, session: Session) {
        // What outlives the session on screen (the size step; after a cleanup the whole
        // filter and the result notice) is the session's to decide.
        let session = match self.session.take() {
            Some(previous) => session.after(previous),
            None => session,
        };
        self.usage = MacOs.disk_usage(&session.root).ok();
        self.categories = app::breakdown(session.tree(), &self.home);
        // Every category included, at the scan root.
        self.explorer = Some(Explorer::new(session.tree(), &self.home));
        (self.hovered, self.hovered_row) = (None, None);
        self.session = Some(session);
        self.focused = None;
    }

    /// Applies `change` to the analyzer; the chart and rows are rebuilt by it. The hover
    /// pointed into the view on screen before and is dropped.
    fn analyze(&mut self, change: impl FnOnce(&mut Explorer, &FileTree), cx: &mut Context<Self>) {
        if let (Some(session), Some(explorer)) = (&self.session, &mut self.explorer) {
            change(explorer, session.tree());
            (self.hovered, self.hovered_row) = (None, None);
            cx.notify();
        }
    }

    /// A click on a folder: in the chart, the list or the breadcrumb.
    fn open_dir(&mut self, target: NodeId, cx: &mut Context<Self>) {
        self.analyze(
            |explorer, tree| {
                explorer.open(tree, target);
            },
            cx,
        );
    }

    /// A click on a legend item: the category is excluded, or included again.
    fn toggle_category(&mut self, category: Category, cx: &mut Context<Self>) {
        self.analyze(|explorer, tree| explorer.toggle(tree, category), cx);
    }

    fn include_all_categories(&mut self, cx: &mut Context<Self>) {
        self.analyze(|explorer, tree| explorer.include_all(tree), cx);
    }

    fn reveal(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let path = session.tree().path_of(id);
            self.reveal_path(&path, cx);
        }
    }

    /// Shows `path` in Finder. Changes nothing on disk.
    pub(crate) fn reveal_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.message = MacOs
            .reveal_in_file_manager(path)
            .err()
            .map(|err| format!("Could not reveal in Finder: {err}"));
        cx.notify();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Scan".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.open_root(path, true, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn show_history(&mut self, cx: &mut Context<Self>) {
        self.view = View::History;
        self.reload_history();
        cx.notify();
    }

    fn reload_history(&mut self) {
        let loaded =
            shift_out_core::storage::History::open(&self.paths.history_db).and_then(|h| h.list());
        match loaded {
            Ok(entries) => self.history = entries,
            Err(err) => self.message = Some(format!("Could not read the history: {err}")),
        }
    }

    // --- rendering ---

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, label: &'static str, view: View, cx: &mut Context<Self>| {
            let active = self.view == view;
            div()
                .id(id)
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                // The active item: the tint plus a bar on its left edge.
                .border_l_2()
                .border_color(if active {
                    rgb(ui::ACCENT)
                } else {
                    gpui::transparent_black().into()
                })
                .text_color(rgb(if active { ui::TEXT } else { ui::TEXT_SECONDARY }))
                .when(active, |d| d.bg(ui::selected()))
                .when(!active, |d| {
                    d.hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if view == View::History {
                        this.show_history(cx);
                    } else {
                        this.view = view;
                        cx.notify();
                    }
                }))
        };
        div()
            .w(px(junk_layout::SIDEBAR_WIDTH))
            .flex_none()
            .h_full()
            .bg(rgb(ui::SURFACE))
            .border_r_1()
            .border_color(rgb(ui::BORDER))
            // Room for the traffic lights of the transparent title bar.
            .pt(px(44.))
            .px_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_SECONDARY))
                    .child("OVERVIEW"),
            )
            .child(item("nav-analyzer", "Disk Analyzer", View::Analyzer, cx))
            .child(item("nav-junk", "Junk Inspector", View::Junk, cx))
            .child(div().my_2().h(px(1.)).bg(rgb(ui::BORDER)))
            .child(item("nav-history", "History", View::History, cx))
            .child(item("nav-settings", "Settings", View::Settings, cx))
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = match self.root.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.root.display().to_string(),
        };
        let scanned = self.session.as_ref().filter(|s| s.root == self.root);
        let (cleaning, busy) = (self.removing(), self.busy());
        let updating = self.session.as_ref().is_some_and(Session::is_updating);
        let (total, status) = match (&self.running, scanned) {
            (Some(_), _) => (None, "Scanning…"),
            (None, _) if self.loading.is_some() => (None, "Loading saved scan…"),
            (None, Some(s)) if cleaning => (Some(s.covered()), "Cleaning…"),
            (None, Some(s)) if updating => (Some(s.covered()), "Updating scan…"),
            (None, Some(s)) if s.scan.complete => (Some(s.covered()), "Scan completed"),
            (None, Some(s)) => (Some(s.covered()), "Scan incomplete"),
            (None, None) => (None, "Not scanned"),
        };
        // When the data is from; a scan of an earlier launch is called out as saved.
        let age = scanned
            .filter(|_| self.running.is_none() && self.loading.is_none())
            .map(|s| {
                let ago = format::ago(s.scan.scanned_at, SystemTime::now());
                let saved = if s.scan.from_saved {
                    " (saved scan)"
                } else {
                    ""
                };
                format!(" · Scanned {ago}{saved}")
            })
            .unwrap_or_default();
        let total = match (total, &self.usage) {
            (Some(covered), _) => format!("{} scanned", human(covered)),
            (None, Some(usage)) => format!("{} volume", human(usage.total_bytes)),
            (None, None) => "Size unknown".to_string(),
        };
        let scan_button = if self.running.is_some() {
            ui::button("scan", "Cancel", Button::Secondary, true)
                .on_click(cx.listener(|this, _, _, cx| this.cancel_scan(cx)))
        } else {
            let label = if scanned.is_some() { "Rescan" } else { "Scan" };
            // No scan can start while a cleanup run is in progress.
            ui::button("scan", label, Button::Primary, !busy).when(!busy, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    let root = this.root.clone();
                    this.start_scan(root, cx);
                }))
            })
        };
        // The Disk Analyzer's category bar is the one bar for the volume, and its legend
        // states the free space; while it is on screen this line leaves the free space out.
        let legend_shown = self.view == View::Analyzer
            && self.session.is_some()
            && self.running.is_none()
            && self.loading.is_none();
        // The Junk Inspector leaves the line out: the volume is the Disk Analyzer's subject,
        // and the candidate list gets the room.
        let shown = self.usage.filter(|_| self.view != View::Junk);
        let volume = shown.map(|usage| {
            let used = usage.total_bytes.saturating_sub(usage.free_bytes);
            let text = if legend_shown {
                format!(
                    "Volume: {} used of {}",
                    human(used),
                    human(usage.total_bytes)
                )
            } else {
                format!(
                    "Volume: {} used · {} free of {}",
                    human(used),
                    human(usage.free_bytes),
                    human(usage.total_bytes)
                )
            };
            div()
                .text_xs()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(text)
        });
        div()
            .flex_none()
            .px(px(junk_layout::CONTENT_PAD_X))
            .pt(px(junk_layout::HEADER_PAD_TOP))
            .pb(px(junk_layout::HEADER_PAD_BOTTOM))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(div().text_xl().truncate().child(name))
                            .child(
                                div()
                                    .text_color(rgb(ui::TEXT_SECONDARY))
                                    .child(format!("{total} · {status}{age}")),
                            ),
                    )
                    .child(scan_button),
            )
            .children(volume)
            .children(
                self.message
                    .clone()
                    .or_else(|| self.session.as_ref().and_then(|s| s.cache_error.clone()))
                    .map(ui::notice),
            )
    }

    /// What a scan in progress has to say: entries, bytes, time and the folder in hand. No
    /// percentage, because the total is not known.
    pub(crate) fn scan_lines(&self, running: &Running) -> Vec<Div> {
        let progress = running.progress.lock().unwrap().clone();
        let (entries, bytes, dir) = match progress {
            Some(p) => (p.scanned_entries, p.scanned_bytes, p.current_dir),
            None => (0, 0, running.root.clone()),
        };
        let elapsed = format::elapsed(running.started.elapsed().as_secs());
        vec![
            ui::labelled_line("Entries scanned", entries.to_string()),
            ui::labelled_line("Found so far", human(bytes)),
            ui::labelled_line("Elapsed", elapsed),
            ui::labelled_line("Current folder", format::tilde(&dir, &self.home)),
        ]
    }

    fn progress_panel(&self, running: &Running) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap_2()
            .px_6()
            .child(div().text_xl().pb_2().child("Scanning…"))
            .children(self.scan_lines(running))
            .into_any_element()
    }
}

impl Render for ShiftOut {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The Filters dialog belongs to the candidate list: it goes when the list does.
        if !self.can_filter() {
            self.filters_open = false;
        }
        let body = match (self.view, &self.running) {
            (View::History, _) => self.history_view(cx),
            (View::Settings, _) => self.settings_view(cx),
            // A cleanup run owns the Junk Inspector from the confirm until the list is back.
            (View::Junk, _) if self.busy() => self.junk_view(cx),
            (_, Some(running)) => self.progress_panel(running),
            (_, None) if self.loading.is_some() => {
                ui::empty_state("Loading the saved scan…").into_any_element()
            }
            (View::Analyzer, None) => self.analyzer_view(cx),
            (View::Junk, None) => self.junk_view(cx),
        };
        div()
            .size_full()
            // A dialog is laid over everything in here.
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // Escape closes the dialog that is open: the confirm dialog, or else the
                // Filters dialog. No key confirms anything.
                if event.keystroke.key == "escape" {
                    if this.session.as_ref().is_some_and(Session::is_confirming) {
                        this.close_confirm(cx);
                    } else {
                        this.close_filters(cx);
                    }
                }
            }))
            .flex()
            .bg(rgb(ui::BG))
            .text_color(rgb(ui::TEXT))
            .text_sm()
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .pt(px(junk_layout::MAIN_PAD_TOP))
                    .flex()
                    .flex_col()
                    .child(self.header(cx))
                    .child(div().flex_1().min_h(px(0.)).child(body)),
            )
            .children(self.filters_dialog(cx))
            // The confirm dialog is the last child: nothing is ever laid over it.
            .children(self.confirm_dialog(cx))
    }
}

/// Housekeeping of the saved scans, once per launch. Every background task that reads or
/// saves a scan calls this first and waits for it, so it runs off the main thread and is over
/// before this process can be saving a scan.
fn prune_saved_scans_once(paths: &DataPaths) {
    static PRUNED: Once = Once::new();
    PRUNED.call_once(|| {
        app::prune_saved_scans(paths);
    });
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let (default, min) = (junk_layout::DEFAULT_WINDOW, junk_layout::MIN_WINDOW);
        let bounds = Bounds::centered(None, size(px(default.0), px(default.1)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(min.0), px(min.1))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Shift Out".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |window, cx| {
                let app = cx.new(|cx| {
                    let mut app = ShiftOut::new(cx);
                    // The default root is not scanned at launch; its saved scan is shown.
                    let root = app.root.clone();
                    app.open_root(root, false, cx);
                    app
                });
                // Closing the window quits the app, which would cut a removal short before it
                // is recorded: the window stays until the removal is over. While the scan is
                // updated or the disk is scanned again after it, the window can be closed.
                let shown = app.clone();
                window.on_window_should_close(cx, move |_, cx| !shown.read(cx).removing());
                app
            },
        )
        .unwrap();
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.activate(true);
    });
}
