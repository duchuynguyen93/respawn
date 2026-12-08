//! Application state, the bridge to the background service, and every action the UI can take.
//! Rendering lives in `ui/`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use respawn_core::{
    AppVolume, AudioProfile, AudioState, Filter, Flow, Game, GameId, Library, Platform, PlayStats,
    Service, ServiceCommand, ServiceConfig, ServiceEvent, ServiceHandle, Session, Settings, Sort,
    Source, Store, Trigger, covers as net_covers,
};
#[cfg(not(windows))]
use respawn_core::{MockPlatform, mock_sessions};
use respawn_win::tray::{self, TrayCommand, TrayEvent, TrayHandle};

use crate::covers::{self, CoverCache, Lookup};
use crate::i18n::{Lang, t, tf};

/// How often the UI drains the service channel and refreshes the playing clock.
const PUMP: Duration = Duration::from_millis(100);
const TOAST_FOR: Duration = Duration::from_millis(2200);
const WARNINGS_KEPT: usize = 20;
/// Minimum gap between two `SetAppVolume` sent while a mixer slider moves.
const VOLUME_EVERY: Duration = Duration::from_millis(100);
/// After release, service snapshots may still carry the old value for a moment.
const VOLUME_HOLD: Duration = Duration::from_millis(600);
#[cfg(not(windows))]
pub const HS80_PROFILE: &str = "hs80-game";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Library,
    Audio,
    Settings,
}

/// Which inline list of the profile editor is open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditorPick {
    TriggerGame,
    Output,
    Input,
    AddApp,
}

pub struct Editor {
    pub id: String,
    pub pick: Option<EditorPick>,
    pub confirm_delete: bool,
}

/// What `main` builds before the window exists: the platform and the store, with a fresh
/// folder seeded with demo data.
pub struct Boot {
    pub platform: Arc<dyn Platform>,
    pub store: Store,
}

impl Boot {
    /// The Windows backend on Windows; everywhere else the mock platform, seeded with demo data.
    pub fn new() -> Self {
        #[cfg(windows)]
        let platform: Arc<dyn Platform> = Arc::new(respawn_win::WinPlatform::new());
        #[cfg(not(windows))]
        let platform: Arc<dyn Platform> = Arc::new(MockPlatform::new());
        let store = Store::new(platform.data_dir());
        #[cfg(not(windows))]
        seed_demo(&store);
        Boot { platform, store }
    }
}

/// Fills a fresh data folder with mock history, favourites and two audio profiles, so every
/// screen has something to show. Runs before the service starts: it reads these files once.
#[cfg(not(windows))]
fn seed_demo(store: &Store) {
    if !store.has_sessions_file() {
        for s in mock_sessions(now_secs()) {
            if let Err(e) = store.append_session(&s) {
                log::warn!("cannot seed sessions: {e}");
                break;
            }
        }
    }
    if !store.dir().join("profiles.json").exists() {
        let hs80 = AudioProfile {
            id: HS80_PROFILE.into(),
            name: "HS80 Game".into(),
            enabled: true,
            trigger: Trigger::Game(GameId("steam:1245620".into())),
            output: Some("hs80".into()),
            input: Some("hs80-mic".into()),
            volumes: vec![
                AppVolume {
                    exe_name: "discord.exe".into(),
                    volume: 0.4,
                    muted: None,
                },
                AppVolume {
                    exe_name: "spotify.exe".into(),
                    volume: 0.25,
                    muted: None,
                },
            ],
            restore_on_exit: true,
        };
        let stream = AudioProfile {
            id: "stream-mode".into(),
            name: "Stream Mode".into(),
            enabled: false,
            trigger: Trigger::Exe("obs64.exe".into()),
            output: Some("realtek".into()),
            input: None,
            volumes: vec![AppVolume {
                exe_name: "chrome.exe".into(),
                volume: 0.3,
                muted: Some(true),
            }],
            restore_on_exit: true,
        };
        if let Err(e) = store.save_profiles(&[hs80, stream]) {
            log::warn!("cannot seed profiles: {e}");
        }
    }
    if !store.dir().join("library-meta.json").exists() {
        let mut meta = std::collections::HashMap::new();
        for id in ["steam:1245620", "steam:1145350", "steam:1086940"] {
            meta.insert(
                GameId(id.into()),
                respawn_core::GameMeta {
                    favorite: true,
                    ..Default::default()
                },
            );
        }
        if let Some(m) = meta.get_mut(&GameId("steam:1245620".into())) {
            m.audio_profile = Some(HS80_PROFILE.into());
        }
        if let Err(e) = store.save_meta(&meta) {
            log::warn!("cannot seed library meta: {e}");
        }
    }
}

/// Opens the window, or brings the open one to the front. The window shows the long-lived
/// `app` entity; closing it does not drop the entity.
pub fn show_window(app: &Entity<RespawnApp>, cx: &mut App) {
    let current = app.read(cx).window;
    if let Some(handle) = current
        && cx.windows().contains(&handle)
    {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
        cx.activate(true);
        return;
    }
    let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // The title bar draws itself (see `ui`); traffic lights stay on macOS.
        titlebar: Some(TitlebarOptions {
            title: Some("Respawn".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(14.))),
        }),
        window_min_size: Some(size(px(1100.), px(720.))),
        ..component::TitleBar::window_options()
    };
    let view = app.clone();
    match gpui_kit::open_window(options, cx, move |window, cx| {
        view.update(cx, |a, cx| a.attach(window, cx));
        view
    }) {
        Ok((handle, _)) => {
            app.update(cx, |a, _| a.window = Some(handle));
            cx.activate(true);
        }
        Err(e) => log::error!("cannot open window: {e}"),
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The text fields. They belong to one window, so they are built by [`RespawnApp::attach`] each
/// time a window opens and dropped when it closes.
#[derive(Clone)]
pub struct Inputs {
    pub search: Entity<InputState>,
    pub name: Entity<InputState>,
    pub exe: Entity<InputState>,
    pub app: Entity<InputState>,
    pub steam: Entity<InputState>,
}

/// A mixer slider being moved: the last value that went to the service, and the one waiting.
struct VolumeDrag {
    last_sent: Instant,
    pending: Option<f32>,
    /// Set on release; the entry is dropped `VOLUME_HOLD` later.
    released: Option<Instant>,
}

/// What the tray asked for during one pump.
#[derive(Default)]
struct TrayRequests {
    open: bool,
    quit: bool,
    /// Debug builds only: close the window as the close button would.
    close_window: bool,
}

/// All state and the service. This entity outlives the window: with the tray on, closing the
/// window only drops the view and the text fields, tracking and audio profiles keep running.
pub struct RespawnApp {
    pub lang: Lang,
    pub page: Page,
    pub store: Store,
    pub platform: Arc<dyn Platform>,
    service: ServiceHandle,
    events: Receiver<ServiceEvent>,

    pub library: Library,
    pub sessions: Vec<Session>,
    pub stats: PlayStats,
    pub settings: Settings,
    pub filter: Filter,
    pub sort: Sort,
    /// Ids shown in the grid, in order; rebuilt by `refresh_visible`.
    pub visible: Vec<GameId>,
    pub selected: Option<GameId>,
    pub covers: CoverCache,
    pub running: Vec<(GameId, u64)>,

    pub audio: AudioState,
    pub profiles: Vec<AudioProfile>,
    pub active_profiles: Vec<String>,
    pub editor: Option<Editor>,
    pub detail_profile_open: bool,
    pub warnings: Vec<String>,

    /// `Some` while a window is open.
    pub inputs: Option<Inputs>,
    window: Option<AnyWindowHandle>,
    pub focus: FocusHandle,

    tray: Option<(TrayHandle, Receiver<TrayEvent>)>,
    quitting: bool,
    /// Debug builds only (`RESPAWN_DEBUG_TRAY`): behave as if a tray existed, see `debug_tray`.
    fake_tray: bool,
    cover_dir: Option<PathBuf>,
    cover_done_tx: mpsc::Sender<GameId>,
    cover_done: Receiver<GameId>,
    volume_drags: HashMap<String, VolumeDrag>,

    pub toast: Option<(&'static str, Instant)>,
    /// Whole seconds of the last clock redraw, so the banner repaints once per second.
    last_clock_sec: u64,
    pub grid_scroll: UniformListScrollHandle,
    pub page_scroll: ScrollHandle,
    pub detail_scroll: ScrollHandle,
    pub editor_scroll: ScrollHandle,
    demo_started: bool,
    /// Lives as long as the app: flushes the service on quit.
    _subs: Vec<Subscription>,
    /// Lives as long as the current window.
    window_subs: Vec<Subscription>,
}

impl RespawnApp {
    /// Builds the state and starts the service. No window yet: [`show_window`] opens one.
    pub fn new(boot: Boot, cx: &mut Context<Self>) -> Self {
        let Boot { platform, store } = boot;
        let mut settings = store.load_settings();
        // The registry is the truth; the saved flag may be stale (entry removed by hand).
        if cfg!(windows) {
            settings.start_with_windows = respawn_win::autostart::is_enabled();
        }
        let lang = settings
            .language
            .as_deref()
            .and_then(Lang::from_code)
            .unwrap_or_else(Lang::detect);

        let mut library = Library::new();
        library.merge(store.load_library_cache(), Vec::new());
        library.set_meta_map(store.load_meta());
        let sessions = store.load_sessions();
        let stats = PlayStats::from_sessions(&sessions).with_utc_offset(platform.utc_offset_secs());
        let profiles = store.load_profiles();

        let (service, events) = Service::spawn(
            platform.clone() as Arc<dyn Platform>,
            store.clone(),
            ServiceConfig::default(),
        );

        // Flush the service (restores audio) when the app quits by any route.
        let subs = vec![cx.on_app_quit(|this, _| {
            this.service.shutdown();
            async {}
        })];
        let (cover_done_tx, cover_done) = mpsc::channel();

        let mut this = RespawnApp {
            lang,
            page: Page::Library,
            store,
            platform,
            service,
            events,
            library,
            sessions,
            stats,
            filter: Filter {
                source: settings.filter_source,
                ..Default::default()
            },
            sort: settings.sort,
            settings,
            visible: Vec::new(),
            selected: None,
            covers: CoverCache::default(),
            running: Vec::new(),
            audio: AudioState::default(),
            profiles,
            active_profiles: Vec::new(),
            editor: None,
            detail_profile_open: false,
            warnings: Vec::new(),
            inputs: None,
            window: None,
            focus: cx.focus_handle(),
            tray: None,
            quitting: false,
            fake_tray: cfg!(debug_assertions) && std::env::var_os("RESPAWN_DEBUG_TRAY").is_some(),
            cover_dir: net_covers::cache_dir(),
            cover_done_tx,
            cover_done,
            volume_drags: HashMap::new(),
            toast: None,
            last_clock_sec: 0,
            grid_scroll: UniformListScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            editor_scroll: ScrollHandle::new(),
            demo_started: false,
            _subs: subs,
            window_subs: Vec::new(),
        };
        this.refresh_visible();
        if this.settings.close_to_tray {
            this.start_tray();
        }

        // One loop, alive as long as the app (not the window), drains the service and tray
        // channels (std mpsc has no waker) and repaints the clock. Window work happens out here:
        // a window cannot be opened from inside an update of the entity it shows.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PUMP).await;
                let Ok(req) = this.update(cx, |s, cx| s.pump(cx)) else {
                    break;
                };
                if req.close_window {
                    let window = this.update(cx, |s, _| s.window).ok().flatten();
                    if let Some(w) = window {
                        cx.update(|cx| {
                            let _ = w.update(cx, |_, window, _| window.remove_window());
                        });
                    }
                }
                if req.quit {
                    let _ = this.update(cx, |s, cx| s.quit(cx));
                } else if req.open
                    && let Some(app) = this.upgrade()
                {
                    cx.update(|cx| show_window(&app, cx));
                }
            }
        })
        .detach();
        this
    }

    /// Wires a freshly opened window: text fields and their subscriptions.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.lang;
        let input = |window: &mut Window, cx: &mut Context<Self>, placeholder: String| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let tr = |k: &str| t(lang, k).into_owned();
        let search = input(window, cx, tr("search.placeholder"));
        let name_input = input(window, cx, tr("editor.name_placeholder"));
        let exe_input = input(window, cx, tr("editor.exe_placeholder"));
        let app_input = input(window, cx, tr("editor.add_app_placeholder"));
        let steam_input = input(window, cx, tr("settings.steam_auto"));

        let mut subs = Vec::new();
        subs.push(cx.subscribe(&search, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.filter.query = state.read(cx).value().to_string();
                this.refresh_visible();
                cx.notify();
            }
        }));
        subs.push(
            cx.subscribe(&name_input, |this, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let name = state.read(cx).value().to_string();
                    this.edit_profile(cx, |p| p.name = name);
                }
            }),
        );
        subs.push(
            cx.subscribe(&exe_input, |this, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let exe = state.read(cx).value().trim().to_lowercase();
                    if !exe.is_empty() {
                        this.edit_profile(cx, |p| p.trigger = Trigger::Exe(exe));
                        this.sync_profile_meta();
                    }
                }
            }),
        );
        subs.push(
            cx.subscribe(&app_input, |this, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    let exe = state.read(cx).value().trim().to_lowercase();
                    this.add_profile_app(&exe, cx);
                }
            }),
        );
        subs.push(
            cx.subscribe(&steam_input, |this, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let text = state.read(cx).value().trim().to_string();
                    this.set_steam_root(&text, cx);
                }
            }),
        );
        // A search typed before the window was closed still filters the grid.
        let query = self.filter.query.clone();
        search.update(cx, |s, cx| s.set_value(query, window, cx));
        self.inputs = Some(Inputs {
            search,
            name: name_input,
            exe: exe_input,
            app: app_input,
            steam: steam_input,
        });
        self.window_subs = subs;
        self.sync_steam_input(window, cx);
        if !self.demo_started {
            self.demo_started = true;
            self.run_demo_script(window, cx);
        }
    }

    // ---- window and tray -----------------------------------------------------------------

    /// True when closing the window keeps the app (and the tray icon) alive.
    fn hide_on_close(&self) -> bool {
        self.has_tray() && self.settings.close_to_tray
    }

    pub fn has_tray(&self) -> bool {
        self.tray.is_some() || self.fake_tray
    }

    /// Called for every closed window; ours decides between hiding and quitting.
    pub fn on_window_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if self.window.map(|w| w.window_id()) != Some(id) {
            return;
        }
        self.window = None;
        self.inputs = None;
        self.window_subs.clear();
        self.editor = None;
        if !self.hide_on_close() {
            self.quit(cx);
        }
    }

    /// Flushes the service (audio goes back to how it was) and ends the process.
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        self.service.shutdown();
        if let Some((tray, _)) = &self.tray {
            tray.send(TrayCommand::Remove);
        }
        cx.quit();
    }

    fn start_tray(&mut self) {
        if self.tray.is_some() {
            return;
        }
        match tray::spawn() {
            Ok((handle, rx)) => {
                self.tray = Some((handle, rx));
                self.sync_tray_labels();
                self.sync_tray_tooltip();
            }
            Err(e) => log::info!("no tray icon: {e}"),
        }
    }

    fn sync_tray_labels(&self) {
        if let Some((tray, _)) = &self.tray {
            tray.send(TrayCommand::SetLabels {
                open: self.tr("tray.open"),
                quit: self.tr("tray.quit"),
            });
        }
    }

    fn sync_tray_tooltip(&self) {
        if let Some((tray, _)) = &self.tray {
            let title = self
                .running
                .first()
                .and_then(|(id, _)| self.library.get(id))
                .map(|g| g.title.clone());
            tray.send(TrayCommand::SetTooltip(tray::tooltip(title.as_deref())));
        }
    }

    // ---- text ----------------------------------------------------------------------------

    pub fn tr(&self, key: &str) -> String {
        t(self.lang, key).into_owned()
    }

    pub fn trf(&self, key: &str, args: &[(&str, &str)]) -> String {
        tf(self.lang, key, args)
    }

    pub fn set_lang(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        self.lang = lang;
        self.settings.language = Some(lang.code().to_string());
        self.commit_settings();
        let tr = |k: &str| SharedString::from(t(lang, k).into_owned());
        if let Some(i) = self.inputs.clone() {
            i.search.update(cx, |s, cx| {
                s.set_placeholder(tr("search.placeholder"), window, cx)
            });
            i.name.update(cx, |s, cx| {
                s.set_placeholder(tr("editor.name_placeholder"), window, cx)
            });
            i.exe.update(cx, |s, cx| {
                s.set_placeholder(tr("editor.exe_placeholder"), window, cx)
            });
            i.app.update(cx, |s, cx| {
                s.set_placeholder(tr("editor.add_app_placeholder"), window, cx)
            });
            i.steam.update(cx, |s, cx| {
                s.set_placeholder(tr("settings.steam_auto"), window, cx)
            });
        }
        self.sync_tray_labels();
        cx.notify();
    }

    pub fn show_toast(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.toast = Some((key, Instant::now()));
        cx.notify();
    }

    // ---- service bridge ------------------------------------------------------------------

    fn pump(&mut self, cx: &mut Context<Self>) -> TrayRequests {
        let mut changed = false;
        while let Ok(ev) = self.events.try_recv() {
            self.handle_event(ev);
            changed = true;
        }
        while let Ok(id) = self.cover_done.try_recv() {
            // A cover landed on disk: forget the "no art" verdict so the card reloads.
            self.covers.forget(&id);
            changed = true;
        }
        self.flush_volumes();
        let mut req = TrayRequests::default();
        if let Some((_, rx)) = &self.tray {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    TrayEvent::Open => req.open = true,
                    TrayEvent::Quit => req.quit = true,
                }
            }
        }
        self.debug_tray(&mut req);
        let now = now_secs();
        if !self.running.is_empty() && now != self.last_clock_sec {
            changed = true;
        }
        self.last_clock_sec = now;
        if self
            .toast
            .is_some_and(|(_, since)| since.elapsed() > TOAST_FOR)
        {
            self.toast = None;
            changed = true;
        }
        // No window means nothing to repaint; skip the notify so a hidden app stays idle.
        if changed && self.window.is_some() {
            cx.notify();
        }
        req
    }

    /// Debug builds only: `RESPAWN_DEBUG_TRAY=1` pretends a tray exists (Mac has none) and
    /// `<data dir>/debug-tray` with `open`, `close` or `quit` stands in for the tray menu and
    /// the window's close button, to exercise the hide/show path without Windows.
    fn debug_tray(&mut self, req: &mut TrayRequests) {
        if !cfg!(debug_assertions) {
            return;
        }
        let path = self.store.dir().join("debug-tray");
        let Ok(cmd) = std::fs::read_to_string(&path) else {
            return;
        };
        let _ = std::fs::remove_file(&path);
        match cmd.trim() {
            "open" => req.open = true,
            "quit" => req.quit = true,
            "close" => req.close_window = true,
            _ => {}
        }
    }

    fn handle_event(&mut self, ev: ServiceEvent) {
        match ev {
            ServiceEvent::Library(scans) => {
                let manual: Vec<Game> = self
                    .library
                    .games()
                    .iter()
                    .filter(|g| g.source == Source::Manual)
                    .cloned()
                    .collect();
                self.library.merge(scans, manual);
                self.covers.clear();
                self.refresh_visible();
                self.service
                    .send(ServiceCommand::SetGames(self.library.games().to_vec()));
                self.sync_tray_tooltip();
                self.download_covers();
            }
            ServiceEvent::Audio(mut state) => {
                // Sliders being dragged keep the value under the finger.
                for s in &mut state.sessions {
                    if self.volume_drags.contains_key(&s.exe_name)
                        && let Some(mine) = self
                            .audio
                            .sessions
                            .iter()
                            .find(|m| m.exe_name == s.exe_name)
                    {
                        s.volume = mine.volume;
                    }
                }
                self.audio = state;
            }
            ServiceEvent::Running(running) => {
                self.running = running;
                self.sync_tray_tooltip();
            }
            ServiceEvent::SessionRecorded(s) => {
                self.sessions.push(s);
                self.rebuild_stats();
                self.refresh_visible();
            }
            ServiceEvent::ProfileActive(ids) => self.active_profiles = ids,
            // Game Mode UI comes with the next step.
            ServiceEvent::GameMode { .. } | ServiceEvent::System(_) => {}
            ServiceEvent::Warning(w) => {
                self.warnings.push(w);
                let extra = self.warnings.len().saturating_sub(WARNINGS_KEPT);
                self.warnings.drain(..extra);
            }
        }
    }

    fn rebuild_stats(&mut self) {
        self.stats = PlayStats::from_sessions(&self.sessions)
            .with_utc_offset(self.platform.utc_offset_secs());
    }

    pub fn refresh_visible(&mut self) {
        self.filter.source = self.settings.filter_source;
        self.visible = self
            .library
            .visible(&self.filter, self.sort, &self.stats)
            .into_iter()
            .map(|g| g.id.clone())
            .collect();
    }

    // ---- covers --------------------------------------------------------------------------

    /// Fetches missing cover art off the UI thread; each saved image is reported through
    /// `cover_done`, and the next pump reloads that card.
    fn download_covers(&self) {
        let Some(dir) = self.cover_dir.clone() else {
            return;
        };
        let games = self.library.games().to_vec();
        let tx = self.cover_done_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("covers".into())
            .spawn(move || {
                net_covers::download_missing(&games, &dir, |id, _| {
                    let _ = tx.send(id.clone());
                });
            });
        if let Err(e) = spawned {
            log::warn!("cannot start cover download: {e}");
        }
    }

    /// Starts decoding the art of `game` once (its own file or a downloaded one); draws the
    /// placeholder until it is ready or when there is none.
    pub fn cover(&mut self, game: &Game, cx: &mut Context<Self>) -> Lookup {
        if self.covers.begin_load(&game.id) {
            let path = match &self.cover_dir {
                Some(dir) => net_covers::resolve(game, dir),
                None => game.cover.local.clone(),
            };
            match path {
                None => self.covers.finish_load(game.id.clone(), None),
                Some(path) => {
                    let id = game.id.clone();
                    cx.spawn(async move |this, cx| {
                        let img = cx
                            .background_executor()
                            .spawn(async move { covers::load(&path) })
                            .await;
                        let _ = this.update(cx, |s, cx| {
                            s.covers.finish_load(id, img);
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
        }
        self.covers.lookup(&game.id)
    }

    // ---- navigation and library actions --------------------------------------------------

    pub fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }

    pub fn select_game(&mut self, id: Option<GameId>, cx: &mut Context<Self>) {
        self.selected = id;
        self.detail_profile_open = false;
        cx.notify();
    }

    pub fn open_game(&mut self, id: GameId, cx: &mut Context<Self>) {
        self.page = Page::Library;
        self.select_game(Some(id), cx);
    }

    pub fn set_source(&mut self, source: Option<Source>, cx: &mut Context<Self>) {
        self.settings.filter_source = source;
        self.filter.favorites_only = false;
        self.commit_settings();
        self.refresh_visible();
        cx.notify();
    }

    pub fn set_favorites_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.filter.favorites_only = on;
        if on {
            self.settings.filter_source = None;
            self.commit_settings();
        }
        self.refresh_visible();
        cx.notify();
    }

    pub fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.sort = sort;
        self.settings.sort = sort;
        self.commit_settings();
        self.refresh_visible();
        cx.notify();
    }

    pub fn is_running(&self, id: &GameId) -> Option<u64> {
        self.running.iter().find(|(g, _)| g == id).map(|(_, s)| *s)
    }

    pub fn launch(&mut self, id: GameId, cx: &mut Context<Self>) {
        if self.is_running(&id).is_none() {
            self.service.send(ServiceCommand::Launch(id));
        }
        cx.notify();
    }

    pub fn toggle_favorite(&mut self, id: &GameId, cx: &mut Context<Self>) {
        let m = self.library.meta_mut(id);
        m.favorite = !m.favorite;
        self.commit_meta();
        self.refresh_visible();
        cx.notify();
    }

    pub fn toggle_hidden(&mut self, id: &GameId, cx: &mut Context<Self>) {
        let m = self.library.meta_mut(id);
        m.hidden = !m.hidden;
        let hidden = m.hidden;
        self.commit_meta();
        if hidden && self.selected.as_ref() == Some(id) {
            self.selected = None;
        }
        self.refresh_visible();
        cx.notify();
    }

    pub fn hidden_count(&self) -> usize {
        self.library
            .meta_map()
            .iter()
            .filter(|(id, m)| m.hidden && self.library.get(id).is_some())
            .count()
    }

    pub fn unhide_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<GameId> = self.library.meta_map().keys().cloned().collect();
        for id in ids {
            self.library.meta_mut(&id).hidden = false;
        }
        self.commit_meta();
        self.refresh_visible();
        cx.notify();
    }

    /// Attaches `profile` to `game` (or detaches with `None`). The profile only fires on its
    /// trigger, so attaching also makes this game the profile's trigger.
    pub fn attach_profile(
        &mut self,
        game: &GameId,
        profile: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.detail_profile_open = false;
        let current = self.library.meta(game).audio_profile;
        if let Some(old) = current
            && profile.as_ref() != Some(&old)
            && let Some(p) = self.profiles.iter_mut().find(|p| p.id == old)
            && p.trigger == Trigger::Game(game.clone())
        {
            // Nothing left to fire it: fall back to an exe trigger the user can edit.
            p.trigger = Trigger::Exe(String::new());
        }
        match profile {
            Some(id) => {
                if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
                    p.trigger = Trigger::Game(game.clone());
                }
                self.commit_profiles();
                self.sync_profile_meta();
                self.library.meta_mut(game).audio_profile = Some(id);
            }
            None => self.library.meta_mut(game).audio_profile = None,
        }
        self.commit_meta();
        cx.notify();
    }

    /// Keeps `GameMeta::audio_profile` in line with the profile triggers.
    pub fn sync_profile_meta(&mut self) {
        let ids: Vec<GameId> = self.library.meta_map().keys().cloned().collect();
        for gid in ids {
            let linked = self.library.meta(&gid).audio_profile;
            if let Some(pid) = linked {
                let still = self
                    .profiles
                    .iter()
                    .any(|p| p.id == pid && p.trigger == Trigger::Game(gid.clone()));
                if !still {
                    self.library.meta_mut(&gid).audio_profile = None;
                }
            }
        }
        for p in &self.profiles {
            if let Trigger::Game(g) = &p.trigger {
                let m = self.library.meta_mut(g);
                if m.audio_profile.is_none() {
                    m.audio_profile = Some(p.id.clone());
                }
            }
        }
        self.commit_meta();
    }

    fn commit_meta(&self) {
        if let Err(e) = self.store.save_meta(self.library.meta_map()) {
            log::warn!("cannot save library meta: {e}");
        }
    }

    // ---- settings ------------------------------------------------------------------------

    fn commit_settings(&self) {
        if let Err(e) = self.store.save_settings(&self.settings) {
            log::warn!("cannot save settings: {e}");
        }
        self.service
            .send(ServiceCommand::SetSettings(self.settings.clone()));
    }

    pub fn set_poll_secs(&mut self, secs: u32, cx: &mut Context<Self>) {
        self.settings.poll_secs = secs;
        self.settings = self.settings.clone().sanitized();
        cx.notify();
    }

    /// Writes the poll interval once the slider is released.
    pub fn save_settings(&mut self) {
        self.commit_settings();
    }

    /// Takes effect at once: the tray icon appears or goes away with the switch.
    pub fn set_close_to_tray(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.close_to_tray = on;
        if on {
            self.start_tray();
        } else {
            // Dropping the handle removes the icon and stops the tray thread.
            self.tray = None;
        }
        self.commit_settings();
        cx.notify();
    }

    pub fn set_start_with_windows(&mut self, on: bool, cx: &mut Context<Self>) {
        match respawn_win::autostart::set(on) {
            Ok(()) => self.settings.start_with_windows = on,
            Err(e) => {
                log::warn!("cannot change autostart: {e}");
                self.show_toast("toast.autostart_failed", cx);
            }
        }
        self.commit_settings();
        cx.notify();
    }

    pub fn set_steam_root(&mut self, text: &str, cx: &mut Context<Self>) {
        let new = (!text.is_empty()).then(|| std::path::PathBuf::from(text));
        if new != self.settings.steam_root {
            self.settings.steam_root = new;
            self.commit_settings();
            self.rescan(cx);
        }
    }

    fn sync_steam_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .settings
            .steam_root
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        if let Some(i) = &self.inputs {
            i.steam.update(cx, |s, cx| s.set_value(text, window, cx));
        }
    }

    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        self.service.send(ServiceCommand::Rescan);
        self.show_toast("toast.rescanning", cx);
    }

    pub fn open_data_folder(&self, cx: &mut Context<Self>) {
        cx.open_with_system(self.store.dir());
    }

    pub fn copy_diagnostics(&mut self, cx: &mut Context<Self>) {
        let text = format!(
            "Respawn {}\nplatform: {}\nos: {}\ngames: {} ({} hidden)\nsessions: {}\nprofiles: {}\ndata dir: {}\nwarnings:\n{}\nlog tail:\n{}",
            env!("CARGO_PKG_VERSION"),
            self.platform.name(),
            std::env::consts::OS,
            self.library.games().len(),
            self.hidden_count(),
            self.sessions.len(),
            self.profiles.len(),
            self.store.dir().display(),
            self.warnings.join("\n"),
            crate::logging::tail(&self.store, 30),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast("toast.copied", cx);
    }

    // ---- audio ---------------------------------------------------------------------------

    pub fn set_default_device(&mut self, id: &str, flow: Flow) {
        for d in self.audio.devices.iter_mut().filter(|d| d.flow == flow) {
            d.is_default = d.id == id;
        }
        self.service.send(ServiceCommand::SetDefaultDevice {
            device_id: id.to_string(),
            flow,
        });
    }

    /// Slider moved: show it now, send to the service at most every `VOLUME_EVERY`.
    pub fn set_session_volume(&mut self, exe: &str, volume: f32) {
        let v = volume.clamp(0.0, 1.0);
        for s in self.audio.sessions.iter_mut().filter(|s| s.exe_name == exe) {
            s.volume = v;
        }
        let now = Instant::now();
        let drag = self
            .volume_drags
            .entry(exe.to_string())
            .or_insert_with(|| VolumeDrag {
                last_sent: now - VOLUME_EVERY,
                pending: None,
                released: None,
            });
        drag.released = None;
        if now.duration_since(drag.last_sent) >= VOLUME_EVERY {
            drag.last_sent = now;
            drag.pending = None;
            self.service.send(ServiceCommand::SetAppVolume {
                exe_name: exe.to_string(),
                volume: v,
            });
        } else {
            drag.pending = Some(v);
        }
    }

    /// Slider released: the last value always goes out.
    pub fn finish_session_volume(&mut self, exe: &str) {
        if let Some(drag) = self.volume_drags.get_mut(exe) {
            if let Some(v) = drag.pending.take() {
                self.service.send(ServiceCommand::SetAppVolume {
                    exe_name: exe.to_string(),
                    volume: v,
                });
            }
            drag.last_sent = Instant::now();
            drag.released = Some(Instant::now());
        }
    }

    /// Sends values held back by the throttle and forgets drags released a while ago.
    fn flush_volumes(&mut self) {
        let now = Instant::now();
        for (exe, drag) in &mut self.volume_drags {
            if let Some(v) = drag.pending
                && now.duration_since(drag.last_sent) >= VOLUME_EVERY
            {
                drag.pending = None;
                drag.last_sent = now;
                self.service.send(ServiceCommand::SetAppVolume {
                    exe_name: exe.clone(),
                    volume: v,
                });
            }
        }
        self.volume_drags.retain(|_, d| {
            d.released
                .is_none_or(|at| now.duration_since(at) < VOLUME_HOLD)
        });
    }

    pub fn toggle_session_mute(&mut self, exe: &str) {
        let muted = !self
            .audio
            .sessions
            .iter()
            .any(|s| s.exe_name == exe && s.muted);
        for s in self.audio.sessions.iter_mut().filter(|s| s.exe_name == exe) {
            s.muted = muted;
        }
        self.service.send(ServiceCommand::SetAppMute {
            exe_name: exe.to_string(),
            muted,
        });
    }

    // ---- audio profiles ------------------------------------------------------------------

    fn commit_profiles(&self) {
        if let Err(e) = self.store.save_profiles(&self.profiles) {
            log::warn!("cannot save profiles: {e}");
        }
        self.service
            .send(ServiceCommand::SetProfiles(self.profiles.clone()));
    }

    pub fn profile(&self, id: &str) -> Option<&AudioProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Applies `f` to the profile being edited, then saves.
    pub fn edit_profile(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut AudioProfile)) {
        let Some(id) = self.editor.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
            f(p);
            self.commit_profiles();
            cx.notify();
        }
    }

    /// Edit without saving (slider drag); `finish_profile_edit` saves on release.
    pub fn edit_profile_live(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut AudioProfile)) {
        let Some(id) = self.editor.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
            f(p);
            cx.notify();
        }
    }

    pub fn finish_profile_edit(&mut self) {
        self.commit_profiles();
    }

    pub fn set_profile_enabled(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) {
            p.enabled = on;
            self.commit_profiles();
            cx.notify();
        }
    }

    pub fn new_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = format!(
            "profile-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis())
        );
        let default_out = self
            .audio
            .devices
            .iter()
            .find(|d| d.flow == Flow::Render && d.is_default)
            .map(|d| d.id.clone());
        let trigger = self
            .selected
            .clone()
            .map_or(Trigger::Exe(String::new()), Trigger::Game);
        self.profiles.push(AudioProfile {
            id: id.clone(),
            name: self.tr("editor.new_name"),
            enabled: true,
            trigger,
            output: default_out,
            input: None,
            volumes: Vec::new(),
            restore_on_exit: true,
        });
        self.commit_profiles();
        self.sync_profile_meta();
        self.open_editor(&id, window, cx);
    }

    pub fn open_editor(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.profile(id).cloned() else {
            return;
        };
        self.editor = Some(Editor {
            id: id.to_string(),
            pick: None,
            confirm_delete: false,
        });
        let exe = match &p.trigger {
            Trigger::Exe(e) => e.clone(),
            Trigger::Game(_) => String::new(),
        };
        if let Some(i) = &self.inputs {
            i.name.update(cx, |s, cx| s.set_value(p.name, window, cx));
            i.exe.update(cx, |s, cx| s.set_value(exe, window, cx));
            i.app.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        cx.notify();
    }

    pub fn set_editor_pick(&mut self, pick: Option<EditorPick>, cx: &mut Context<Self>) {
        if let Some(e) = &mut self.editor {
            e.pick = if e.pick == pick { None } else { pick };
        }
        cx.notify();
    }

    pub fn set_trigger_game(&mut self, game: GameId, cx: &mut Context<Self>) {
        self.edit_profile(cx, |p| p.trigger = Trigger::Game(game));
        self.sync_profile_meta();
        if let Some(e) = &mut self.editor {
            e.pick = None;
        }
    }

    /// Switches the trigger kind in the editor; a game trigger needs a game, so the exe kind
    /// keeps whatever is typed.
    pub fn set_trigger_kind_exe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self
            .inputs
            .as_ref()
            .map(|i| i.exe.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        self.edit_profile(cx, |p| p.trigger = Trigger::Exe(typed));
        self.sync_profile_meta();
        let _ = window;
    }

    pub fn set_trigger_kind_game(&mut self, cx: &mut Context<Self>) {
        let first = self
            .selected
            .clone()
            .or_else(|| self.visible.first().cloned());
        if let Some(g) = first {
            self.set_trigger_game(g, cx);
        }
    }

    pub fn add_profile_app(&mut self, exe: &str, cx: &mut Context<Self>) {
        let exe = exe.trim().to_lowercase();
        if exe.is_empty() {
            return;
        }
        let start = self
            .audio
            .sessions
            .iter()
            .find(|s| s.exe_name == exe)
            .map_or(1.0, |s| s.volume);
        self.edit_profile(cx, |p| {
            if !p.volumes.iter().any(|v| v.exe_name == exe) {
                p.volumes.push(AppVolume {
                    exe_name: exe,
                    volume: start,
                    muted: None,
                });
            }
        });
        if let Some(e) = &mut self.editor {
            e.pick = None;
        }
    }

    pub fn delete_profile(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editor.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        self.profiles.retain(|p| p.id != id);
        self.commit_profiles();
        self.sync_profile_meta();
        self.editor = None;
        cx.notify();
    }

    pub fn request_delete(&mut self, cx: &mut Context<Self>) {
        let confirmed = self.editor.as_ref().is_some_and(|e| e.confirm_delete);
        if confirmed {
            self.delete_profile(cx);
        } else if let Some(e) = &mut self.editor {
            e.confirm_delete = true;
            cx.notify();
        }
    }

    // ---- demo ----------------------------------------------------------------------------

    /// Debug-only scripted steps for automatic screenshots, e.g.
    /// `RESPAWN_DEMO="page:audio,edit:0"`. Steps: `page:audio|settings|library`, `select:N` and
    /// `launch:N` (N indexes the visible grid), `lang:vi`, `edit:N` (profile N), `fav:N`.
    fn run_demo_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(script) = std::env::var("RESPAWN_DEMO")
            .ok()
            .filter(|_| cfg!(debug_assertions))
        else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            // Let the first scan arrive before the steps touch the library.
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            for step in script.split(',').filter(|s| !s.trim().is_empty()) {
                let step = step.trim().to_string();
                let _ = this.update_in(cx, |this, window, cx| {
                    let (name, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
                    let nth = arg.parse::<usize>().ok();
                    match name {
                        "page" => match arg {
                            "audio" => this.set_page(Page::Audio, cx),
                            "settings" => this.set_page(Page::Settings, cx),
                            _ => this.set_page(Page::Library, cx),
                        },
                        "select" => {
                            if let Some(id) = nth.and_then(|n| this.visible.get(n).cloned()) {
                                this.open_game(id, cx);
                            }
                        }
                        "launch" => {
                            if let Some(id) = nth.and_then(|n| this.visible.get(n).cloned()) {
                                this.open_game(id.clone(), cx);
                                this.launch(id, cx);
                            }
                        }
                        "lang" => {
                            if let Some(l) = Lang::from_code(arg) {
                                this.set_lang(l, window, cx);
                            }
                        }
                        "edit" => {
                            this.set_page(Page::Audio, cx);
                            if let Some(id) =
                                nth.and_then(|n| this.profiles.get(n)).map(|p| p.id.clone())
                            {
                                this.open_editor(&id, window, cx);
                            }
                        }
                        "fav" => {
                            if let Some(id) = nth.and_then(|n| this.visible.get(n).cloned()) {
                                this.toggle_favorite(&id, cx);
                            }
                        }
                        "scroll" => {
                            if let Some(v) = nth {
                                this.grid_scroll.scroll_to_item(v, ScrollStrategy::Top);
                                cx.notify();
                            }
                        }
                        "pick" => {
                            let pick = match arg {
                                "game" => Some(EditorPick::TriggerGame),
                                "output" => Some(EditorPick::Output),
                                "app" => Some(EditorPick::AddApp),
                                _ => None,
                            };
                            this.set_editor_pick(pick, cx);
                        }
                        "detailpick" => {
                            this.detail_profile_open = true;
                            cx.notify();
                        }
                        _ => log::warn!("unknown demo step {step}"),
                    }
                });
                cx.background_executor()
                    .timer(Duration::from_millis(1000))
                    .await;
            }
        })
        .detach();
    }
}
