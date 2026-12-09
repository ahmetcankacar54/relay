//! The main window (port of electron/main/windows.ts): made on demand, hidden to the menu bar
//! when closed, and freed a minute after (window-release.ts) unless something still reports to it.
//! It opens where and as large as it was left on the same displays (frame.rs).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use relay_core::shared::external_links::is_external_link;
use relay_core::shared::routes::{Destination, PageIntent, intent_hash};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, LogicalSize, Manager, WebviewWindow, WebviewWindowBuilder, WindowEvent};

use super::frame::{
    self, Display, Frame, FrameStore, Observed, Pace, Placement, Recorder, Throttle, WindowState,
};
use super::release::{WindowRelease, WindowReleaseOptions};
use super::{INDEX_PAGE, page_url, relay_page};
use crate::state::{STATE, lock};

pub const LABEL: &str = "main";

/// The main window was closed to the menu bar; showing it again clears this.
static CLOSED_TO_TRAY: AtomicBool = AtomicBool::new(false);
/// Its page is loading: a navigation waits for it to finish.
static LOADING: AtomicBool = AtomicBool::new(false);
/// It is the front window (focused): kept from its own focus events, so nobody waits for the main
/// thread to ask.
static FRONT: AtomicBool = AtomicBool::new(false);
/// Pages asked for while it loaded (`relay:navigate` arguments).
static PENDING: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());
/// The Dock icon was hidden with the window (Cmd+Q).
#[cfg(target_os = "macos")]
static DOCK_HIDDEN: AtomicBool = AtomicBool::new(false);

/// The frames the window was left at (frame.rs), read from the file when it is first made.
static FRAMES: Mutex<Option<Recorder>> = Mutex::new(None);
/// The last write of the frames failed: the next save writes even when nothing changed.
static FRAMES_UNSAVED: AtomicBool = AtomicBool::new(false);
/// Saves while the window moves or is resized: at most once a second, and at the end.
static SAVE_PACE: Mutex<Throttle> = Mutex::new(Throttle::new(frame::SAVE_INTERVAL_MS));
/// The clock `SAVE_PACE` counts on.
static PACE_CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

/// A closed main window stays loaded a minute, then its page is freed; `show` makes it again. A
/// sign-in or a Desktop operation in progress keeps it.
static RELEASE: LazyLock<WindowRelease> = LazyLock::new(|| {
    WindowRelease::new(WindowReleaseOptions::new(
        // Only a window closed to the menu bar: Cmd+H, a minimized window and macOS occlusion
        // also hide it, and such a window must stay.
        || {
            CLOSED_TO_TRAY.load(Ordering::SeqCst)
                && current().is_some_and(|w| {
                    !w.is_visible().unwrap_or(true) && !w.is_minimized().unwrap_or(false)
                })
        },
        || STATE.main_window_busy(),
        || {
            if let Some(released) = current() {
                let _ = released.destroy();
            }
        },
    ))
});

fn release() -> &'static WindowRelease {
    &RELEASE
}

fn current() -> Option<WebviewWindow> {
    crate::state::app()?.get_webview_window(LABEL)
}

/// The main window, when it exists.
pub fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

/// Whether its page is still loading.
pub fn is_loading(app: &AppHandle) -> bool {
    window(app).is_some() && LOADING.load(Ordering::SeqCst)
}

/// Whether the main window is the front window: it exists, is shown and has the focus.
pub fn is_front() -> bool {
    FRONT.load(Ordering::SeqCst)
}

/// The address `target` (a destination of src/app/routes.ts: a page, a Settings tab or a
/// Sessions thread) and its optional intent open: `#/hesaplar?ekle`, `#/oturumlar/<thread id>`.
fn page_hash(target: &str, want: Option<&str>) -> Option<String> {
    Destination::parse(target).map(|page| {
        let intent = want.and_then(|want| {
            serde_json::from_value::<PageIntent>(serde_json::Value::String(want.into())).ok()
        });
        intent_hash(page, intent)
    })
}

/// Shows the main window on `target` (a destination of src/app/routes.ts, with an optional
/// intent): a window made now opens there, a loaded one is told to go. A notification's click on
/// a session gives `oturumlar/<thread id>`; when the Sessions page shows already, it reacts to the
/// changed address.
pub fn open_page(app: &AppHandle, target: &str, want: Option<&str>) {
    let fresh = window(app).is_none();
    let hash = page_hash(target, want);
    show(app, hash.as_deref());
    if fresh || window(app).is_none() {
        return;
    }
    if LOADING.load(Ordering::SeqCst) {
        lock(&PENDING).push((target.to_owned(), want.map(str::to_owned)));
    } else {
        crate::events::navigate(target, want);
    }
}

pub fn show(app: &AppHandle, hash: Option<&str>) {
    if !STATE.initialized() {
        return;
    }
    if window(app).is_none() && STATE.service.get().is_some() {
        create(app, hash);
    }
    let Some(window) = window(app) else {
        return;
    };
    // Cmd+Q hides the Dock icon with the window; opening it again brings it back. Only when
    // hidden: showing a visible Dock icon again re-activates the app.
    #[cfg(target_os = "macos")]
    if DOCK_HIDDEN.swap(false, Ordering::SeqCst) {
        let _ = app.set_dock_visibility(true);
    }
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    let _ = window.show();
    let _ = window.set_focus();
    shown();
}

/// Electron's "show" event: the window is back from the menu bar.
fn shown() {
    CLOSED_TO_TRAY.store(false, Ordering::SeqCst);
    release().cancel();
}

/// Cmd+Q: close the window and keep Relay running in the menu bar. Without a tray there is
/// nothing to stay for, so it quits. The switch window is left alone: it follows the menu bar
/// panel and the switch story.
pub fn close_to_tray(app: &AppHandle) {
    if !STATE.has_tray() {
        crate::lifecycle::quit();
        return;
    }
    if let Some(window) = window(app) {
        remember_frame(&window, false);
        let _ = window.hide();
        close_window_to_tray();
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(panel) = super::panel::TrayPanel::current() {
            panel.hide();
        }
        DOCK_HIDDEN.store(true, Ordering::SeqCst);
        let _ = app.set_dock_visibility(false);
    }
}

/// The main window went to the menu bar: free its page if it stays there.
fn close_window_to_tray() {
    FRONT.store(false, Ordering::SeqCst);
    CLOSED_TO_TRAY.store(true, Ordering::SeqCst);
    release().arm();
}

/// Cmd+W. The main window closes as its close button does: it hides and Relay stays in the menu
/// bar. The menu bar panel hides; other windows are left alone.
pub fn close_focused_window(app: &AppHandle) {
    let focused = app
        .webview_windows()
        .into_values()
        .find(|w| w.is_focused().unwrap_or(false));
    let Some(focused) = focused else {
        return;
    };
    if focused.label() == LABEL {
        let _ = focused.close();
    }
    #[cfg(target_os = "macos")]
    if focused.label() == super::panel::LABEL
        && let Some(panel) = super::panel::TrayPanel::current()
    {
        panel.hide();
    }
}

/// Makes the main window on `hash` (`#/planlama`), shown.
pub fn create(app: &AppHandle, hash: Option<&str>) -> Option<WebviewWindow> {
    let pages = app.clone();
    let links = app.clone();
    // Where it was left on these displays; a frame out of reach opens centred.
    let displays = displays(app);
    let home = home_display(app);
    let placement = with_frames(|frames| frames.placement(&displays, home));
    let (width, height) = match placement {
        Placement::Saved { frame, .. } | Placement::Centred(frame) => (frame.width, frame.height),
        Placement::System => frame::DEFAULT_SIZE,
    };
    let mut builder = WebviewWindowBuilder::new(app, LABEL, page_url(INDEX_PAGE, hash))
        .title("Relay")
        .inner_size(width, height)
        .min_inner_size(frame::MIN_SIZE.0, frame::MIN_SIZE.1)
        // Files dragged onto the window reach the page as `dragover` and `drop` (the Sessions
        // composer takes images that way). Tauri's own handler would answer every file drag
        // itself, so the page never saw them. A drop anywhere else is cancelled by the page
        // (src/lib/file-drop-guard.ts), so a stray file never replaces it.
        .disable_drag_drop_handler()
        // Only Relay's own pages load here.
        .on_navigation(move |url| relay_page(&pages, url))
        // A link opens in the browser only when it is one of the allow-listed pages; no window opens.
        .on_new_window(move |url, _features| {
            if is_external_link(url.as_str()) {
                let _ = links.run_on_main_thread({
                    let url = url.to_string();
                    move || {
                        let _ = tauri_plugin_opener::open_url(url, None::<&str>);
                    }
                });
            }
            NewWindowResponse::Deny
        })
        .on_page_load(|_window, payload| match payload.event() {
            PageLoadEvent::Started => LOADING.store(true, Ordering::SeqCst),
            PageLoadEvent::Finished => {
                LOADING.store(false, Ordering::SeqCst);
                for (target, want) in std::mem::take(&mut *lock(&PENDING)) {
                    crate::events::navigate(&target, want.as_deref());
                }
            }
        });
    if let Placement::Saved { frame, .. } | Placement::Centred(frame) = placement {
        builder = builder.position(frame.x, frame.y);
    }
    #[cfg(target_os = "macos")]
    {
        // The sidebar shows the system material (the `vibrant` variant in src/styles/theme.css).
        // 16 px from the left: the three buttons end at 68 px, inside the 84 px collapsed rail.
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(16.0, 19.0))
            .transparent(true);
    }
    #[cfg(not(target_os = "macos"))]
    {
        // The window takes the page colour, so nothing flashes before the page draws.
        let dark = app
            .get_webview_window(LABEL)
            .and_then(|w| w.theme().ok())
            .or_else(|| dark_theme_hint(app))
            == Some(tauri::Theme::Dark);
        builder = builder.background_color(if dark {
            tauri::window::Color(0x10, 0x0f, 0x0e, 0xff)
        } else {
            tauri::window::Color(0xf5, 0xf4, 0xf2, 0xff)
        });
    }
    LOADING.store(true, Ordering::SeqCst);
    let window = match builder.build() {
        Ok(window) => window,
        Err(error) => {
            LOADING.store(false, Ordering::SeqCst);
            eprintln!("Relay could not open its window. {error}");
            return None;
        }
    };
    #[cfg(target_os = "macos")]
    {
        // AppKit views: on the main thread (boot makes the window from its own thread).
        let vibrant = window.clone();
        super::on_main(app, move || {
            use window_vibrancy::{NSVisualEffectMaterial, NSVisualEffectState, apply_vibrancy};
            let _ = apply_vibrancy(
                &vibrant,
                NSVisualEffectMaterial::Sidebar,
                Some(NSVisualEffectState::FollowsWindowActiveState),
                None,
            );
        });
    }
    let _ = window.set_min_size(Some(LogicalSize::new(frame::MIN_SIZE.0, frame::MIN_SIZE.1)));
    match placement {
        Placement::Saved {
            state: WindowState::Maximized,
            ..
        } => {
            let _ = window.maximize();
        }
        Placement::Saved {
            state: WindowState::FullScreen,
            ..
        } => {
            let _ = window.set_fullscreen(true);
        }
        // Where the system put it is its normal frame, should it be maximised before it moves.
        Placement::System => {
            if let Some(observed) = observe(&window)
                && observed.state == WindowState::Normal
            {
                with_frames(|frames| frames.seed(observed.frame));
            }
        }
        _ => {}
    }
    let own = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Focused(focused) => FRONT.store(*focused, Ordering::SeqCst),
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => frame_changed(&own),
        WindowEvent::CloseRequested { api, .. } => {
            let to_tray = !STATE.quitting() && STATE.has_tray();
            // Before it hides or minimises; a window that really closes is written at once.
            remember_frame(&own, !to_tray);
            if to_tray {
                api.prevent_close();
                // Linux desktops without a tray area would leave a hidden window unreachable.
                if cfg!(target_os = "linux") {
                    let _ = own.minimize();
                } else {
                    let _ = own.hide();
                }
                close_window_to_tray();
            }
        }
        WindowEvent::Destroyed => {
            FRONT.store(false, Ordering::SeqCst);
            release().cancel();
            LOADING.store(false, Ordering::SeqCst);
            lock(&PENDING).clear();
        }
        _ => {}
    });
    shown();
    Some(window)
}

/// Saves the main window's frame before Relay quits.
pub fn remember_frame_at_quit(app: &AppHandle) {
    if let Some(window) = window(app) {
        remember_frame(&window, true);
    }
}

fn frames_file() -> PathBuf {
    crate::host::relay_paths().data.join(frame::FILE_NAME)
}

/// Runs `with` on the remembered frames, read from the file the first time. Never read a window
/// or the displays inside: those wait for the main thread, which may be waiting for this lock.
fn with_frames<T>(with: impl FnOnce(&mut Recorder) -> T) -> T {
    let mut frames = lock(&FRAMES);
    let recorder = frames.get_or_insert_with(|| Recorder::new(FrameStore::load(&frames_file())));
    with(recorder)
}

/// The displays now, in points.
fn displays(app: &AppHandle) -> Vec<Display> {
    app.available_monitors()
        .unwrap_or_default()
        .iter()
        .map(display)
        .collect()
}

fn display(monitor: &tauri::Monitor) -> Display {
    let (position, size) = (monitor.position(), monitor.size());
    Display::from_physical(
        position.x,
        position.y,
        size.width,
        size.height,
        monitor.scale_factor(),
    )
}

/// The display the pointer is on, or the main one.
fn home_display(app: &AppHandle) -> Option<Display> {
    app.cursor_position()
        .ok()
        .and_then(|at| app.monitor_from_point(at.x, at.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
        .map(|monitor| display(&monitor))
}

/// The window's frame and state now, in points; None when it cannot be read.
fn observe(window: &WebviewWindow) -> Option<Observed> {
    let scale = window.scale_factor().ok()?;
    let position = window.outer_position().ok()?.to_logical::<f64>(scale);
    let size = window.inner_size().ok()?.to_logical::<f64>(scale);
    let state = if window.is_fullscreen().unwrap_or(false) {
        WindowState::FullScreen
    } else if window.is_maximized().unwrap_or(false) {
        WindowState::Maximized
    } else {
        WindowState::Normal
    };
    Some(Observed {
        frame: Frame {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        },
        state,
        minimized: window.is_minimized().unwrap_or(false),
    })
}

/// Saves the window's frame for the displays now. `wait` writes the file on this thread; else
/// another thread writes it, so the main thread never waits for the disk.
fn remember_frame(window: &WebviewWindow, wait: bool) {
    let Some(observed) = observe(window) else {
        return;
    };
    let displays = displays(window.app_handle());
    let write = move || {
        with_frames(|frames| {
            if frames.record(&displays, &observed) || FRAMES_UNSAVED.load(Ordering::SeqCst) {
                // A failed write is tried again at the next save.
                let failed = frames.store.save(&frames_file()).is_err();
                FRAMES_UNSAVED.store(failed, Ordering::SeqCst);
            }
        });
    };
    if wait {
        write();
    } else {
        std::thread::spawn(write);
    }
}

/// The window moved or was resized: save now, or once the second since the last save is up.
fn frame_changed(window: &WebviewWindow) {
    let now = pace_now();
    let pace = lock(&SAVE_PACE).changed(now);
    match pace {
        Pace::Now => remember_frame(window, false),
        Pace::After(delay) => super::release::after(
            Duration::from_millis(delay),
            Box::new(|| {
                lock(&SAVE_PACE).fired(pace_now());
                // On the timer's own thread; the window as it is now, if it is still there.
                if let Some(window) = current() {
                    remember_frame(&window, true);
                }
            }),
        ),
        Pace::Wait => {}
    }
}

fn pace_now() -> u64 {
    u64::try_from(PACE_CLOCK.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The system's light or dark preference, read from any open window.
#[cfg(not(target_os = "macos"))]
fn dark_theme_hint(app: &AppHandle) -> Option<tauri::Theme> {
    app.webview_windows().values().find_map(|w| w.theme().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_opens_its_address() {
        assert_eq!(page_hash("genel", None).as_deref(), Some("#/genel"));
        assert_eq!(
            page_hash("hesaplar", Some("ekle")).as_deref(),
            Some("#/hesaplar?ekle")
        );
        assert_eq!(
            page_hash("ayarlar/gelismis", None).as_deref(),
            Some("#/ayarlar/gelismis")
        );
        let id = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        assert_eq!(
            page_hash(&format!("oturumlar/{id}"), None),
            Some(format!("#/oturumlar/{id}"))
        );
        assert_eq!(page_hash("oturumlar/not-a-thread", None), None);
        assert_eq!(page_hash("yok", None), None);
    }
}
