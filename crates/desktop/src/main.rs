//! shift-out desktop: scan, inspect junk, review and run a cleanup, show history.
//! Rendering only lives in this file and the `*_view` modules; the logic is in
//! `session`, `quick_select`, `explore` and `sunburst`, and every decision they make is the
//! core's (`shift_out_core::app`).

mod analyzer_view;
mod explore;
mod format;
mod history_view;
mod junk_view;
mod quick_select;
mod session;
mod settings_view;
mod sunburst;
mod ui;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    AnyElement, App, Application, Bounds, Context, PathPromptOptions, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use shift_out_core::app::{self, Category, DataPaths, Rules, ScanSource, Usage};
use shift_out_core::model::{NodeId, ScanProgress};
use shift_out_core::platform::macos::MacOs;
use shift_out_core::platform::{DiskUsage, Platform};
use shift_out_core::scanner::ScanOptions;
use shift_out_core::storage::HistoryEntry;

use explore::{Crumb, DirView, Location};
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

struct Running {
    generation: u64,
    root: PathBuf,
    started: Instant,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<ScanProgress>>>,
}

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
    /// Analyzer: the directory or category on screen, with its cached chart layout and rows.
    /// Its location says which legend item is selected.
    dir_view: Option<Rc<DirView>>,
    hovered: Option<usize>,
    /// Analyzer: category breakdown of the current scan.
    categories: Vec<Usage>,
    /// Junk Inspector: candidate shown in the detail panel.
    focused: Option<usize>,
    history: Vec<HistoryEntry>,
    /// The user's rules file as Settings shows it before there is a scan. A session reads
    /// the file itself and carries its own.
    rules: Rules,
    message: Option<String>,
}

impl ShiftOut {
    fn new() -> Self {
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
            dir_view: None,
            hovered: None,
            categories: Vec::new(),
            focused: None,
            history: Vec::new(),
            message: None,
        }
    }

    /// Shows the saved scan of `root` if there is one. Without one, scans only when
    /// `scan_if_missing` (the user picked this root); at launch the app waits for the button.
    fn open_root(&mut self, root: PathBuf, scan_if_missing: bool, cx: &mut Context<Self>) {
        if self.running.is_some() || self.cleaning() {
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
                // An explicit scan started meanwhile wins.
                if this.loading != Some(generation) {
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

    /// True while the confirmed cleanup is running in the background. Nothing that replaces
    /// the session or changes the rules may start meanwhile.
    pub(crate) fn cleaning(&self) -> bool {
        self.session.as_ref().is_some_and(Session::is_cleaning)
    }

    fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.running.is_some() || self.cleaning() {
            return;
        }
        self.loading = None;
        self.generation += 1;
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(None));
        self.message = None;
        self.usage = MacOs.disk_usage(&root).ok();
        self.root = root.clone();
        self.running = Some(Running {
            generation,
            root: root.clone(),
            started: Instant::now(),
            cancel: cancel.clone(),
            progress: progress.clone(),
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
                    this.running
                        .as_ref()
                        .is_some_and(|r| r.generation == generation)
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
        if let Some(session) = &self.session {
            self.root = session.root.clone();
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

    /// Puts a session on screen, whether it was just scanned or loaded from the saved scan.
    fn show_session(&mut self, mut session: Session) {
        // The size step is a view setting and outlives a rescan; the rest of the filter
        // belongs to the candidates of one scan.
        if let Some(previous) = &self.session {
            session.set_min_size(previous.filter().min_size);
        }
        self.usage = MacOs.disk_usage(&session.root).ok();
        let root_id = session.tree().root_id;
        self.categories = app::breakdown(session.tree(), &self.home);
        self.session = Some(session);
        self.focused = None;
        self.show(Location::Dir(root_id));
    }

    /// Rebuilds the cached chart and rows; called only when the location changes.
    fn show(&mut self, location: Location) {
        if let Some(session) = &self.session {
            let view = explore::view(session.tree(), &self.categories, &self.home, location);
            self.dir_view = Some(Rc::new(view));
            self.hovered = None;
        }
    }

    /// Moves the analyzer to where `step` leads from the location on screen.
    fn navigate(
        &mut self,
        step: impl FnOnce(&shift_out_core::model::FileTree, Location) -> Location,
        cx: &mut Context<Self>,
    ) {
        let (Some(session), Some(view)) = (&self.session, &self.dir_view) else {
            return;
        };
        let next = step(session.tree(), view.location);
        if next != view.location {
            self.show(next);
            cx.notify();
        }
    }

    /// A click on a folder, in the chart or the list. A selected category stays selected.
    fn open_dir(&mut self, target: NodeId, cx: &mut Context<Self>) {
        self.navigate(|tree, at| explore::enter(tree, at, target), cx);
    }

    /// A click on a legend item: that category, or the whole scan when it was selected.
    fn select_category(&mut self, category: Category, cx: &mut Context<Self>) {
        self.navigate(|tree, at| explore::select_category(tree, at, category), cx);
    }

    fn open_crumb(&mut self, crumb: Crumb, cx: &mut Context<Self>) {
        self.navigate(|tree, at| explore::open_crumb(tree, at, crumb), cx);
    }

    fn reveal(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let path = session.tree().path_of(id);
            self.message = MacOs
                .reveal_in_file_manager(&path)
                .err()
                .map(|err| format!("Could not reveal in Finder: {err}"));
            cx.notify();
        }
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
            .w(px(190.))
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
        let cleaning = self.cleaning();
        let (total, status) = match (&self.running, scanned) {
            (Some(_), _) => (None, "Scanning…"),
            (None, _) if self.loading.is_some() => (None, "Loading saved scan…"),
            (None, Some(s)) if cleaning => (Some(s.covered()), "Cleaning…"),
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
            // No scan can start while a cleanup is running.
            ui::button("scan", label, Button::Primary, !cleaning).when(!cleaning, |b| {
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
        let volume = self.usage.map(|usage| {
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
            .px_6()
            .pt_4()
            .pb_3()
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

    fn progress_panel(&self, running: &Running) -> AnyElement {
        let progress = running.progress.lock().unwrap().clone();
        let (entries, bytes, dir) = match progress {
            Some(p) => (p.scanned_entries, p.scanned_bytes, p.current_dir),
            None => (0, 0, running.root.clone()),
        };
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .w(px(130.))
                        .flex_none()
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .child(label),
                )
                .child(div().min_w(px(0.)).truncate().child(value))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap_2()
            .px_6()
            .child(div().text_xl().pb_2().child("Scanning…"))
            .child(line("Entries scanned", entries.to_string()))
            .child(line("Found so far", human(bytes)))
            .child(line(
                "Elapsed",
                format::elapsed(running.started.elapsed().as_secs()),
            ))
            .child(line("Current folder", format::tilde(&dir, &self.home)))
            .into_any_element()
    }
}

impl Render for ShiftOut {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match (self.view, &self.running) {
            (View::History, _) => self.history_view(cx),
            (View::Settings, _) => self.settings_view(cx),
            (_, Some(running)) => self.progress_panel(running),
            (_, None) if self.loading.is_some() => {
                ui::empty_state("Loading the saved scan…").into_any_element()
            }
            (View::Analyzer, None) => self.analyzer_view(cx),
            (View::Junk, None) => self.junk_view(cx),
        };
        div()
            .size_full()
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
                    .pt(px(20.))
                    .flex()
                    .flex_col()
                    .child(self.header(cx))
                    .child(div().flex_1().min_h(px(0.)).child(body)),
            )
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
        let bounds = Bounds::centered(None, size(px(1180.), px(780.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(980.), px(740.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Shift Out".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |window, cx| {
                let app = cx.new(|cx| {
                    let mut app = ShiftOut::new();
                    // The default root is not scanned at launch; its saved scan is shown.
                    let root = app.root.clone();
                    app.open_root(root, false, cx);
                    app
                });
                // Closing the window quits the app, which would cut a running cleanup short
                // before it is recorded: the window stays until the cleanup has finished.
                let shown = app.clone();
                window.on_window_should_close(cx, move |_, cx| !shown.read(cx).cleaning());
                app
            },
        )
        .unwrap();
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.activate(true);
    });
}
