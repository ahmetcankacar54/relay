//! Where the main window was and how large, per arrangement of displays: `main-window.json` in
//! Relay's data folder, private to the owner and replaced atomically. Nothing here touches a
//! window; `main.rs` reads the window and the displays and asks this module what to do.
//!
//! All values are logical points. A frame is the window's outer position and inner size in its
//! normal state; a maximised or full-screen window keeps the frame it had before and remembers
//! the state on top of it.

use std::path::Path;

use relay_core::continuation_journal::{PrivateJsonError, read_private_json, write_private_json};
use serde::{Deserialize, Serialize};

/// The file in Relay's data folder.
pub const FILE_NAME: &str = "main-window.json";
const VERSION: u8 = 1;
/// The arrangements of displays kept; the least recently used goes first.
pub const MAX_ARRANGEMENTS: usize = 16;
/// The main window's size when nothing is remembered.
pub const DEFAULT_SIZE: (f64, f64) = (960.0, 760.0);
/// The smallest the main window may be; a smaller frame is never saved.
pub const MIN_SIZE: (f64, f64) = (720.0, 560.0);
/// How much of the window's title-bar area (its top band) must lie on one display for a saved
/// frame to be used.
pub const VISIBLE_TITLE_BAR: (f64, f64) = (120.0, 80.0);
/// The least time between two saves while the window moves or is resized.
pub const SAVE_INTERVAL_MS: u64 = 1_000;
/// Far more than 16 arrangements need; a larger file is treated as broken.
const MAX_FILE_BYTES: u64 = 256 * 1024;
/// Two positions or sizes this close are the same (scaled values are not always whole).
const SAME_POINTS: f64 = 0.5;
const SAME_SCALE: f64 = 0.01;

/// One display: its position and size in points, and its scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl Display {
    /// A display as the system reports it, in pixels.
    pub fn from_physical(x: i32, y: i32, width: u32, height: u32, scale: f64) -> Display {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        Display {
            x: f64::from(x) / scale,
            y: f64::from(y) / scale,
            width: f64::from(width) / scale,
            height: f64::from(height) / scale,
            scale,
        }
    }

    fn valid(&self) -> bool {
        [self.x, self.y, self.width, self.height, self.scale]
            .iter()
            .all(|v| v.is_finite())
            && self.width > 0.0
            && self.height > 0.0
            && self.scale > 0.0
    }

    fn same(&self, other: &Display) -> bool {
        (self.x - other.x).abs() < SAME_POINTS
            && (self.y - other.y).abs() < SAME_POINTS
            && (self.width - other.width).abs() < SAME_POINTS
            && (self.height - other.height).abs() < SAME_POINTS
            && (self.scale - other.scale).abs() < SAME_SCALE
    }
}

/// The window's outer position and inner size, in points.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    fn valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self.width > 0.0
            && self.height > 0.0
    }

    /// At least the window's minimum size.
    pub fn fits_minimum(&self) -> bool {
        self.valid()
            && self.width >= MIN_SIZE.0 - SAME_POINTS
            && self.height >= MIN_SIZE.1 - SAME_POINTS
    }

    /// At least `VISIBLE_TITLE_BAR` of the window's top band lies on one of `displays`.
    pub fn title_bar_visible(&self, displays: &[Display]) -> bool {
        let (need_width, need_height) = VISIBLE_TITLE_BAR;
        let bottom = self.y + need_height.min(self.height);
        displays.iter().any(|d| {
            let width = (self.x + self.width).min(d.x + d.width) - self.x.max(d.x);
            let height = bottom.min(d.y + d.height) - self.y.max(d.y);
            width >= need_width && height >= need_height
        })
    }

    /// The default size centred on `display`, kept inside it at the top left when it is smaller.
    pub fn centred_on(display: &Display) -> Frame {
        let (width, height) = DEFAULT_SIZE;
        Frame {
            x: display.x + ((display.width - width) / 2.0).max(0.0),
            y: display.y + ((display.height - height) / 2.0).max(0.0),
            width,
            height,
        }
    }
}

/// Maximised and full screen are remembered as states over the normal frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowState {
    #[default]
    Normal,
    Maximized,
    FullScreen,
}

/// What was saved for one arrangement of displays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The displays, in `arrangement` order.
    pub displays: Vec<Display>,
    pub frame: Frame,
    #[serde(default)]
    pub state: WindowState,
}

impl Saved {
    fn valid(&self) -> bool {
        !self.displays.is_empty() && self.displays.iter().all(Display::valid) && self.frame.valid()
    }
}

/// `displays` in a fixed order, so the same arrangement reads the same however it was listed.
pub fn arrangement(displays: &[Display]) -> Vec<Display> {
    let mut sorted = displays.to_vec();
    sorted.sort_by(|a, b| {
        a.x.total_cmp(&b.x)
            .then(a.y.total_cmp(&b.y))
            .then(a.width.total_cmp(&b.width))
            .then(a.height.total_cmp(&b.height))
            .then(a.scale.total_cmp(&b.scale))
    });
    sorted
}

fn same_arrangement(a: &[Display], b: &[Display]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameFile {
    version: u8,
    arrangements: Vec<Saved>,
}

/// The saved frames, most recently used first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameStore {
    arrangements: Vec<Saved>,
}

impl FrameStore {
    /// The frames in `file`. A missing, unreadable or broken file reads as none.
    pub fn load(file: &Path) -> FrameStore {
        let Ok(value) = read_private_json(file, MAX_FILE_BYTES) else {
            return FrameStore::default();
        };
        let Ok(parsed) = serde_json::from_value::<FrameFile>(value) else {
            return FrameStore::default();
        };
        if parsed.version != VERSION {
            return FrameStore::default();
        }
        let mut store = FrameStore::default();
        for saved in parsed.arrangements.into_iter().filter(Saved::valid) {
            let displays = arrangement(&saved.displays);
            if store.position(&displays).is_none() && store.arrangements.len() < MAX_ARRANGEMENTS {
                store.arrangements.push(Saved { displays, ..saved });
            }
        }
        store
    }

    /// Replaces `file` with these frames.
    pub fn save(&self, file: &Path) -> Result<(), PrivateJsonError> {
        let body = FrameFile {
            version: VERSION,
            arrangements: self.arrangements.clone(),
        };
        write_private_json(file, &body, MAX_FILE_BYTES)
    }

    /// The arrangements kept, most recently used first.
    pub fn arrangements(&self) -> &[Saved] {
        &self.arrangements
    }

    fn position(&self, displays: &[Display]) -> Option<usize> {
        let displays = arrangement(displays);
        self.arrangements
            .iter()
            .position(|saved| same_arrangement(&saved.displays, &displays))
    }

    /// What was saved for `displays`.
    pub fn find(&self, displays: &[Display]) -> Option<&Saved> {
        self.position(displays).map(|at| &self.arrangements[at])
    }

    /// What was saved for `displays`, which becomes the most recently used.
    pub fn take_for(&mut self, displays: &[Display]) -> Option<Saved> {
        let at = self.position(displays)?;
        let saved = self.arrangements.remove(at);
        self.arrangements.insert(0, saved.clone());
        Some(saved)
    }

    /// Saves `frame` and `state` for `displays` as the most recently used; the least recently
    /// used arrangement past `MAX_ARRANGEMENTS` goes. False when it was already so.
    pub fn remember(&mut self, displays: &[Display], frame: Frame, state: WindowState) -> bool {
        let saved = Saved {
            displays: arrangement(displays),
            frame,
            state,
        };
        if self.arrangements.first() == Some(&saved) {
            return false;
        }
        if let Some(at) = self.position(displays) {
            self.arrangements.remove(at);
        }
        self.arrangements.insert(0, saved);
        self.arrangements.truncate(MAX_ARRANGEMENTS);
        true
    }
}

/// How to build the main window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Nothing saved for these displays: the default size, where the system puts it.
    System,
    /// The saved frame; a maximised or full-screen state is put back once the window exists.
    Saved { frame: Frame, state: WindowState },
    /// The saved frame would be out of reach: the default size centred on a display.
    Centred(Frame),
}

/// The window as it is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observed {
    pub frame: Frame,
    pub state: WindowState,
    pub minimized: bool,
}

/// The saved frames and the window's last normal frame, which a maximised or full-screen
/// window keeps.
#[derive(Debug, Default)]
pub struct Recorder {
    pub store: FrameStore,
    normal: Option<Frame>,
}

impl Recorder {
    pub fn new(store: FrameStore) -> Recorder {
        Recorder {
            store,
            normal: None,
        }
    }

    /// Where to build the window on `displays`; `home` is the display the pointer is on, or
    /// the main one. The placement's frame becomes the window's normal frame.
    pub fn placement(&mut self, displays: &[Display], home: Option<Display>) -> Placement {
        self.normal = None;
        let Some(saved) = self.store.take_for(displays) else {
            return Placement::System;
        };
        if saved.frame.fits_minimum() && saved.frame.title_bar_visible(displays) {
            self.normal = Some(saved.frame);
            return Placement::Saved {
                frame: saved.frame,
                state: saved.state,
            };
        }
        match home {
            Some(home) => {
                let frame = Frame::centred_on(&home);
                self.normal = Some(frame);
                Placement::Centred(frame)
            }
            None => Placement::System,
        }
    }

    /// The window's normal frame, read once it was built where the system put it.
    pub fn seed(&mut self, frame: Frame) {
        if self.normal.is_none() && frame.fits_minimum() {
            self.normal = Some(frame);
        }
    }

    /// Records the window as `observed` on `displays`. True when the file is to be written:
    /// never for a minimised window or one below its minimum size.
    pub fn record(&mut self, displays: &[Display], observed: &Observed) -> bool {
        if observed.minimized || displays.is_empty() || !observed.frame.valid() {
            return false;
        }
        let frame = match observed.state {
            WindowState::Normal => {
                if !observed.frame.fits_minimum() {
                    return false;
                }
                self.normal = Some(observed.frame);
                observed.frame
            }
            WindowState::Maximized | WindowState::FullScreen => {
                match self
                    .normal
                    .or_else(|| self.store.find(displays).map(|saved| saved.frame))
                {
                    Some(normal) => normal,
                    None if observed.frame.fits_minimum() => observed.frame,
                    None => return false,
                }
            }
        };
        self.store.remember(displays, frame, observed.state)
    }
}

/// When to save after the window moved or was resized: at once, then at most once per
/// `SAVE_INTERVAL_MS`, and once more at the end of a burst. Times are milliseconds on any
/// monotonic clock the caller keeps.
#[derive(Debug)]
pub struct Throttle {
    interval_ms: u64,
    last: Option<u64>,
    pending: bool,
}

/// What the caller does after a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Save now.
    Now,
    /// Save after this many milliseconds (then call `fired`), reading the window as it is then.
    After(u64),
    /// A later save is already due and will see this change.
    Wait,
}

impl Throttle {
    pub const fn new(interval_ms: u64) -> Throttle {
        Throttle {
            interval_ms,
            last: None,
            pending: false,
        }
    }

    /// The window changed at `now`.
    pub fn changed(&mut self, now: u64) -> Pace {
        if self.pending {
            return Pace::Wait;
        }
        match self.last {
            Some(last) if now.saturating_sub(last) < self.interval_ms => {
                self.pending = true;
                Pace::After(last + self.interval_ms - now)
            }
            _ => {
                self.last = Some(now);
                Pace::Now
            }
        }
    }

    /// The save `After` asked for ran at `now`.
    pub fn fired(&mut self, now: u64) {
        self.pending = false;
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(x: f64, y: f64, width: f64, height: f64) -> Display {
        Display {
            x,
            y,
            width,
            height,
            scale: 2.0,
        }
    }

    fn laptop() -> Display {
        display(0.0, 0.0, 1512.0, 982.0)
    }

    /// An external display to the right of the laptop.
    fn external() -> Display {
        display(1512.0, -200.0, 2560.0, 1440.0)
    }

    fn frame(x: f64, y: f64, width: f64, height: f64) -> Frame {
        Frame {
            x,
            y,
            width,
            height,
        }
    }

    fn normal(frame: Frame) -> Observed {
        Observed {
            frame,
            state: WindowState::Normal,
            minimized: false,
        }
    }

    fn file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        (dir, file)
    }

    #[test]
    fn the_file_reads_back_what_was_saved() {
        let (_dir, file) = file();
        let mut store = FrameStore::default();
        store.remember(
            &[laptop()],
            frame(100.0, 80.0, 1000.0, 700.0),
            WindowState::Normal,
        );
        store.remember(
            &[external(), laptop()],
            frame(1700.0, 0.0, 1400.0, 900.0),
            WindowState::Maximized,
        );
        store.save(&file).unwrap();
        assert_eq!(FrameStore::load(&file), store);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "readable by the owner only");
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"maximized\""), "{text}");
    }

    #[test]
    fn each_arrangement_gets_its_own_frame() {
        let mut recorder = Recorder::default();
        let one = [laptop()];
        let two = [laptop(), external()];
        assert!(recorder.record(&one, &normal(frame(50.0, 60.0, 900.0, 700.0))));
        assert!(recorder.record(&two, &normal(frame(1800.0, 100.0, 1600.0, 1000.0))));
        assert_eq!(
            recorder.placement(&one, Some(laptop())),
            Placement::Saved {
                frame: frame(50.0, 60.0, 900.0, 700.0),
                state: WindowState::Normal
            }
        );
        // The order the system lists the displays in does not matter.
        assert_eq!(
            recorder.placement(&[external(), laptop()], Some(laptop())),
            Placement::Saved {
                frame: frame(1800.0, 100.0, 1600.0, 1000.0),
                state: WindowState::Normal
            }
        );
    }

    #[test]
    fn a_frame_on_a_display_that_is_gone_waits_for_it_to_come_back() {
        let mut recorder = Recorder::default();
        let two = [laptop(), external()];
        assert!(recorder.record(&two, &normal(frame(2000.0, 100.0, 1200.0, 800.0))));
        // The external display is unplugged: nothing is saved for the laptop alone.
        assert_eq!(
            recorder.placement(&[laptop()], Some(laptop())),
            Placement::System
        );
        // Plugged in again: the frame is used again.
        assert_eq!(
            recorder.placement(&two, Some(laptop())),
            Placement::Saved {
                frame: frame(2000.0, 100.0, 1200.0, 800.0),
                state: WindowState::Normal
            }
        );
        // The same display moved elsewhere is another arrangement.
        let moved = [laptop(), display(-2560.0, 0.0, 2560.0, 1440.0)];
        assert_eq!(recorder.placement(&moved, None), Placement::System);
    }

    #[test]
    fn a_frame_mostly_off_screen_falls_back_to_the_default_size_centred() {
        let displays = [laptop()];
        // 130 points of the title bar left on screen at the right edge: kept.
        let edge = frame(1512.0 - 130.0, 100.0, 900.0, 700.0);
        assert!(edge.title_bar_visible(&displays));
        // 100 points: not enough.
        let off = frame(1512.0 - 100.0, 100.0, 900.0, 700.0);
        assert!(!off.title_bar_visible(&displays));
        // The title bar above the top of the display, the rest of the window on it.
        assert!(!frame(100.0, -50.0, 900.0, 700.0).title_bar_visible(&displays));
        // Only 60 points of the top band on the display (it ends at 982).
        assert!(!frame(100.0, 922.0, 900.0, 700.0).title_bar_visible(&displays));
        assert!(frame(100.0, 902.0, 900.0, 700.0).title_bar_visible(&displays));

        let mut recorder = Recorder::default();
        recorder.store.remember(&displays, off, WindowState::Normal);
        let centred = frame(276.0, 111.0, 960.0, 760.0);
        assert_eq!(
            recorder.placement(&displays, Some(laptop())),
            Placement::Centred(centred)
        );
        // Without a display to centre on, the system places it.
        assert_eq!(recorder.placement(&displays, None), Placement::System);

        recorder
            .store
            .remember(&displays, edge, WindowState::Normal);
        assert_eq!(
            recorder.placement(&displays, Some(laptop())),
            Placement::Saved {
                frame: edge,
                state: WindowState::Normal
            }
        );
    }

    #[test]
    fn a_small_display_takes_the_default_size_at_its_top_left() {
        let small = display(-800.0, 0.0, 800.0, 600.0);
        assert_eq!(Frame::centred_on(&small), frame(-800.0, 0.0, 960.0, 760.0));
    }

    #[test]
    fn at_most_sixteen_arrangements_are_kept_the_least_recently_used_goes() {
        let mut store = FrameStore::default();
        let arrangement_of =
            |i: usize| [laptop(), display(1512.0, i as f64 * 10.0, 1920.0, 1080.0)];
        for i in 0..MAX_ARRANGEMENTS {
            store.remember(
                &arrangement_of(i),
                frame(10.0, 10.0, 800.0, 600.0),
                WindowState::Normal,
            );
        }
        // Using the oldest makes it the newest.
        assert!(store.take_for(&arrangement_of(0)).is_some());
        store.remember(
            &arrangement_of(MAX_ARRANGEMENTS),
            frame(10.0, 10.0, 800.0, 600.0),
            WindowState::Normal,
        );
        assert_eq!(store.arrangements().len(), MAX_ARRANGEMENTS);
        assert!(store.find(&arrangement_of(0)).is_some());
        assert!(
            store.find(&arrangement_of(1)).is_none(),
            "the least recently used went"
        );
        assert!(store.find(&arrangement_of(MAX_ARRANGEMENTS)).is_some());

        // A file with more is cut to the cap on reading.
        let (_dir, file) = file();
        let mut many = store.arrangements().to_vec();
        many.push(Saved {
            displays: vec![display(0.0, 0.0, 640.0, 480.0)],
            frame: frame(0.0, 0.0, 800.0, 600.0),
            state: WindowState::Normal,
        });
        let body = serde_json::json!({ "version": 1, "arrangements": many });
        write_private_json(&file, &body, MAX_FILE_BYTES).unwrap();
        assert_eq!(FrameStore::load(&file), store);
    }

    #[test]
    fn a_broken_file_reads_as_none_and_is_replaced_at_the_next_save() {
        let (_dir, file) = file();
        assert_eq!(FrameStore::load(&file), FrameStore::default(), "missing");
        for broken in [
            "{not json",
            "[]",
            "{\"version\":99,\"arrangements\":[]}",
            "{\"version\":1,\"arrangements\":[{\"displays\":\"no\"}]}",
            "",
        ] {
            std::fs::write(&file, broken).unwrap();
            assert_eq!(FrameStore::load(&file), FrameStore::default(), "{broken}");
        }
        // Entries with impossible values are dropped, the rest kept.
        std::fs::write(
            &file,
            r#"{"version":1,"arrangements":[
                {"displays":[],"frame":{"x":0,"y":0,"width":800,"height":600}},
                {"displays":[{"x":0,"y":0,"width":0,"height":900,"scale":1}],
                 "frame":{"x":0,"y":0,"width":800,"height":600}},
                {"displays":[{"x":0,"y":0,"width":1512,"height":982,"scale":2}],
                 "frame":{"x":5,"y":6,"width":800,"height":600}}
            ]}"#,
        )
        .unwrap();
        let store = FrameStore::load(&file);
        assert_eq!(store.arrangements().len(), 1);
        assert_eq!(
            store.find(&[laptop()]).unwrap().frame,
            frame(5.0, 6.0, 800.0, 600.0)
        );

        std::fs::write(&file, "garbage").unwrap();
        let mut store = FrameStore::load(&file);
        store.remember(
            &[laptop()],
            frame(1.0, 2.0, 800.0, 600.0),
            WindowState::Normal,
        );
        store.save(&file).unwrap();
        assert_eq!(FrameStore::load(&file), store);
    }

    #[test]
    fn the_throttle_saves_at_once_then_once_a_second_and_at_the_end_of_a_burst() {
        let mut pace = Throttle::new(SAVE_INTERVAL_MS);
        assert_eq!(pace.changed(10_000), Pace::Now);
        // A burst: one save is scheduled for a second after the first, the rest wait for it.
        assert_eq!(pace.changed(10_100), Pace::After(900));
        assert_eq!(pace.changed(10_500), Pace::Wait);
        assert_eq!(pace.changed(10_999), Pace::Wait);
        pace.fired(11_000);
        // Still moving: the next one waits a second after that save.
        assert_eq!(pace.changed(11_200), Pace::After(800));
        pace.fired(12_000);
        // A change long after the burst saves at once.
        assert_eq!(pace.changed(15_000), Pace::Now);
        assert_eq!(pace.changed(16_000), Pace::Now);
    }

    #[test]
    fn maximised_and_full_screen_keep_the_earlier_normal_size() {
        let displays = [laptop()];
        let before = frame(200.0, 150.0, 900.0, 650.0);
        let mut recorder = Recorder::default();
        assert!(recorder.record(&displays, &normal(before)));
        let filled = frame(0.0, 33.0, 1512.0, 949.0);
        for state in [WindowState::Maximized, WindowState::FullScreen] {
            assert!(recorder.record(
                &displays,
                &Observed {
                    frame: filled,
                    state,
                    minimized: false
                }
            ));
            let saved = recorder.store.find(&displays).unwrap();
            assert_eq!((saved.frame, saved.state), (before, state));
        }
        // Built again: the normal frame, then the state on top.
        let mut again = Recorder::new(recorder.store.clone());
        assert_eq!(
            again.placement(&displays, Some(laptop())),
            Placement::Saved {
                frame: before,
                state: WindowState::FullScreen
            }
        );
        // Maximised right after it was built: the frame it was built with is kept.
        assert!(again.record(
            &displays,
            &Observed {
                frame: filled,
                state: WindowState::Maximized,
                minimized: false
            }
        ));
        assert_eq!(again.store.find(&displays).unwrap().frame, before);
        // Built where the system put it, then maximised: the seeded frame is kept.
        let mut fresh = Recorder::default();
        assert_eq!(fresh.placement(&displays, None), Placement::System);
        let system = frame(276.0, 111.0, 960.0, 760.0);
        fresh.seed(system);
        assert!(fresh.record(
            &displays,
            &Observed {
                frame: filled,
                state: WindowState::Maximized,
                minimized: false
            }
        ));
        assert_eq!(fresh.store.find(&displays).unwrap().frame, system);
    }

    #[test]
    fn a_minimised_or_too_small_window_is_never_saved() {
        let displays = [laptop()];
        let mut recorder = Recorder::default();
        assert!(!recorder.record(
            &displays,
            &Observed {
                frame: frame(10.0, 10.0, 900.0, 700.0),
                state: WindowState::Normal,
                minimized: true
            }
        ));
        assert!(!recorder.record(&displays, &normal(frame(10.0, 10.0, 700.0, 700.0))));
        assert!(!recorder.record(&displays, &normal(frame(10.0, 10.0, 900.0, 500.0))));
        assert!(!recorder.record(&[], &normal(frame(10.0, 10.0, 900.0, 700.0))));
        assert!(recorder.store.arrangements().is_empty());
        // The same frame again is nothing new to write.
        assert!(recorder.record(&displays, &normal(frame(10.0, 10.0, 900.0, 700.0))));
        assert!(!recorder.record(&displays, &normal(frame(10.0, 10.0, 900.0, 700.0))));
    }

    #[test]
    fn displays_are_read_in_points() {
        assert_eq!(
            Display::from_physical(3024, -400, 5120, 2880, 2.0),
            display(1512.0, -200.0, 2560.0, 1440.0)
        );
    }
}
