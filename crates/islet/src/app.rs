//! Portable island logic: pointer input and provider reports → presentation
//! state machine → springs → frame and content. No OS calls in here, so all
//! of it is unit-tested.

use crate::content::{
    self, AlarmControl, ClockRow, ConnHit, Control, NavControl, Panel, StopwatchControl, TimerControl, TIMER_ALARM_ID,
};
use crate::platform::{Button, Event, Key};
use islet_core::activity::{
    Activities, Call, CallButton, Hud, Live, MediaCommand, MediaInfo, MicCommand, NavInfo, Report,
};
use islet_core::alarm::{Alarm, AlarmClock, AlarmEvent};
use islet_core::clock::{secs_to_next_minute, LocalTime};
use islet_core::connectivity::{BtState, ConnCommand, ConnUpdate, Radio, WifiState};
use islet_core::geometry::Rect;
use islet_core::i18n::{t as tr, tf};
use islet_core::island::{
    spring_for, target_size, Island, Presentation, Signal, AUTO_COLLAPSE_SECS, LONG_PRESS_SECS, MINIMAL_CIRCLE,
    MINIMAL_GAP,
};
use islet_core::limits::Limits;
use islet_core::prefs::IslandPrefs;
use islet_core::spring::{Animated, Motion, Spring};
use islet_core::stopwatch::{Stopwatch, StopwatchCommand};
use islet_core::timer::{Timer, TimerCommand, TimerEvent};
use islet_render::elements::{Element, Icon};
use islet_render::text::TextEngine;
use islet_render::{Circle, PillFrame, Squircle};
use std::sync::Arc;
use std::time::Duration;

/// Logical window size: the largest state plus spring overshoot (design spec §2).
pub const WINDOW: (f64, f64) = (420.0, 260.0);
/// Gap between the screen's top edge and the pill.
pub const TOP_GAP: f64 = 0.0;
/// Gap between the island and the screen's side, in a corner.
const CORNER_MARGIN: f64 = 16.0;
const SMOOTHING: f32 = 0.6;

/// Frame interval while a spring is moving (60 fps)…
pub const FRAME: Duration = Duration::from_micros(16_667);
/// …and while only the waveform moves (30 fps).
pub const WAVE_FRAME: Duration = Duration::from_micros(33_333);
/// With Power saver the waveform is still, but an open music card's
/// progress bar must keep moving: once a second.
pub const SAVER_TICK: Duration = Duration::from_secs(1);

/// Distance from the pill's round end to the centre of the detached circle
/// in Minimal: half the circle, the gap, and the other half.
const BUBBLE_OFFSET: f64 = MINIMAL_CIRCLE / 2.0 + MINIMAL_GAP + MINIMAL_CIRCLE / 2.0;
/// Merging back is quick and bounce-free.
const BUBBLE_MERGE: Spring = Spring::new(0.32, 1.0);
/// A notification arriving grows out of the pill with a small bounce (as
/// on the phone); going, it is pulled back in gently.
const NOTE_POP: Spring = Spring::new(0.50, 0.62);
const NOTE_CLOSE: Spring = Spring::new(0.48, 0.86);
/// Above this pill height the bubble is fully merged.
const BUBBLE_MAX_H: f64 = 60.0;
/// Expanded content never shows below this pill height…
const CONTENT_FROM_H: f64 = 62.0;
/// …fades in over (at most) the last this-many px of the card's growth…
const CONTENT_FADE_H: f64 = 60.0;
/// …and cards are treated as at least this tall for the fade.
const CONTENT_MIN_FULL_H: f64 = 84.0;
const IDLE_W: f64 = 126.0;
/// The pointer rests this long on the empty island before it grows (and
/// shows its status strip), so passing over the top of the screen doesn't
/// keep opening it.
const HOVER_DELAY: f64 = 0.35;
/// Extra width a compact pill takes for the camera / microphone dot.
const PRIVACY_W: f64 = 14.0;
/// The dot's centre, from the pill's right edge, and its diameter.
const PRIVACY_INSET: f32 = 14.0;
const PRIVACY_DOT: f32 = 6.0;
/// At most one activity switch per this many seconds of scrolling.
const SWITCH_COOLDOWN: f64 = 0.35;
/// Height of the expanded clock and media cards.
#[cfg(test)]
const CLOCK_H: f64 = 168.0 + content::QUICK_H;
const MEDIA_H: f64 = 180.0;
/// How quickly the empty island fades in and out when it hides until
/// hovered (Settings → Look).
const SHOW_SPRING: Spring = Spring::new(0.22, 1.0);

fn smooth(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

/// Scripted demos, selected with `ISLET_DEMO` (or the legacy
/// `ISLET_PERF_DEMO`), used by the perf harness and for visual review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Demo {
    None,
    /// Expand/collapse every 1.2 s (perf harness).
    Toggle,
    /// Walk through every presentation every 1.6 s.
    Tour,
}

impl Demo {
    fn period(self) -> f64 {
        match self {
            Demo::Tour => 1.6,
            _ => 1.2,
        }
    }

    fn signals(self) -> &'static [Signal] {
        match self {
            Demo::None => &[],
            Demo::Toggle => &[Signal::Click],
            Demo::Tour => &[
                Signal::LiveActivities(1), // Compact
                Signal::LiveActivities(2), // Minimal: the bubble splits off
                Signal::Click,             // Expanded
                Signal::LongPress,         // Large
                Signal::Escape,            // back to Minimal
                Signal::LiveActivities(1), // the bubble merges back
                Signal::LiveActivities(0), // Idle
                Signal::PointerEnter,      // Peek
                Signal::PointerLeave,
            ],
        }
    }
}

struct Press {
    at: f64,
    long_fired: bool,
}

/// What the main loop should do about alarms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlarmOut {
    /// Start (true) or stop (false) the alarm sound.
    Sound(bool),
    /// Play the chime once (a focus phase changed).
    Chime,
    /// A one-time alarm rang: save it as turned off.
    Disable(u32),
}

/// What a screen reader is told: the island as a whole, and the buttons
/// on it right now (logical px, window coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct A11y {
    pub label: String,
    pub expanded: bool,
    pub bounds: Rect,
    pub buttons: Vec<(String, Rect)>,
}

/// Things the main loop opens for the island.
#[derive(Debug, Clone, PartialEq)]
pub enum UiAction {
    /// A link or settings URI (Windows Bluetooth settings).
    Url(String),
    /// A file or folder from the shelf, in its default app.
    Path(String),
    /// Islet Settings at a page ("wifi:Home": join Home with a password).
    Settings(String),
    /// Turn a setting on or off and save it (`islet set <key> on|off`).
    SetSwitch(&'static str, bool),
    /// Start the OS's own screenshot tool.
    Screenshot,
    /// Lock the computer.
    Lock,
    /// Open one of the user's shortcuts: a path or a web link.
    Shortcut(String),
    /// The launcher's shortcut: open the launcher.
    Launcher,
    /// The quick-note shortcut: open the quick-note box.
    QuickNote,
    /// Read the screen's brightness for the Controls panel's slider.
    ReadBrightness,
    /// Ask a program to close (the performance alert's button).
    CloseProgram(u32),
    /// Read how worn the laptop's battery is, for the System panel.
    ReadBatteryHealth,
    /// Switch between the dark and the light look.
    DarkMode,
    /// Read each app's volume, for the Controls panel's mixer.
    ReadMixer,
    /// Set one app's volume (its id from the mixer, in percent).
    SetAppVolume(String, u8),
    /// A shelf file dragged out of the island: start the system's drag.
    DragOut(Vec<String>),
    /// A message for the paired phone (a quick reply, "ring", text).
    Phone(islet_core::phone::ToPhone),
    /// Put text on the clipboard (shared from the phone).
    CopyText(String),
}

/// How long what the phone was doing stays worth offering (seconds).
const PICKUP_SECS: f64 = 30.0 * 60.0;

/// What a tap on a "pick up from your phone" row does.
#[derive(Debug, Clone, PartialEq)]
enum PickUp {
    /// Start a timer here with what was left of the phone's.
    Timer(f64, String),
    Copy(String),
    Open(String),
}

/// Windows has no public API to connect Bluetooth devices: its settings do.
const BLUETOOTH_SETTINGS: &str = "ms-settings:bluetooth";

/// How long "Hide for an hour" and "Pause pop-ups" last.
const QUIET_SECS: f64 = 3600.0;
/// One tap of the lyrics-timing buttons.
const LYRICS_STEP: f64 = 0.5;

/// What an open island shows.
enum OpenContent<'a> {
    /// The right-click menu.
    Menu,
    Call(Call),
    Agenda,
    Custom(&'a islet_core::activity::Custom),
    Notes,
    Alarm(&'a Alarm),
    Panel(Panel),
    Timer(&'a Timer),
    /// The stopwatch card (None: not started yet).
    Stopwatch(Option<&'a Stopwatch>),
    Nav(&'a NavInfo),
    Media(&'a MediaInfo),
    Battery,
    Clock,
}

pub struct App {
    island: Island,
    activities: Activities,
    w: Animated,
    h: Animated,
    r: Animated,
    /// Bubble centre relative to the pill's round end: 0 = merged.
    bubble: Animated,
    hovered: bool,
    /// When the pointer came to rest on the empty island (it grows once
    /// HOVER_DELAY has passed).
    hover_since: Option<f64>,
    press: Option<Press>,
    /// A media control being pressed, and the scrub position while dragging.
    control: Option<Control>,
    /// A navigation-card button being pressed, and pressed buttons to act on.
    nav_control: Option<NavControl>,
    nav_actions: Vec<NavControl>,
    /// Alarms: the schedule, a pressed Snooze/Stop button, and work for the loop.
    alarms: AlarmClock,
    alarm_control: Option<AlarmControl>,
    alarm_out: Vec<AlarmOut>,
    /// Open the island briefly on the next tick (a focus phase changed).
    pending_peek: bool,
    /// The timer (authoritative copy), how it was started (for Repeat),
    /// whether its finish is ringing, a pressed button, and the second shown.
    timer: Option<Timer>,
    timer_last: Option<TimerCommand>,
    timer_ringing: bool,
    timer_control: Option<TimerControl>,
    timer_sec: i64,
    /// The stopwatch, the card button being pressed, and the
    /// last tenth/second drawn.
    stopwatch: Option<Stopwatch>,
    stopwatch_control: Option<StopwatchControl>,
    stopwatch_shown: i64,
    /// The file shelf; whether files are being dragged over the island (and
    /// whether that opened it); and a pending save.
    shelf: Vec<islet_core::shelf::ShelfItem>,
    dragging: bool,
    drag_opened: bool,
    shelf_dirty: bool,
    /// Notes and to-dos (todo.json), and whether to save them.
    todo: islet_core::todo::Todo,
    todo_dirty: bool,
    /// The class timetable, and the day its lessons were last laid out for.
    timetable: islet_core::timetable::Timetable,
    lessons_day: i64,
    /// Calendar events and lessons together, in order: what "up next" and
    /// the agenda read. (The month card shows the calendar alone.)
    soon: Vec<islet_core::calendar::CalEvent>,
    /// When the sleep timer pauses what's playing (None: off).
    sleep_at: Option<f64>,
    /// The quick timer's length (an index into `content::QUICK_MINUTES`).
    quick: usize,
    /// Where the pointer last was (scrolling over the timer changes its length).
    pointer: (f64, f64),
    /// The photo behind Control Centre, when one is set.
    cc_photo: Option<islet_core::activity::ArtImage>,
    /// The month the calendar card shows (None: this month).
    cal_view: Option<(i32, u8)>,
    /// Clipboard history (in memory only; empty while the feature is off).
    clip: islet_core::clipboard::History,
    /// Entries to put back on the clipboard (for main to hand over).
    clip_out: Vec<islet_core::clipboard::Clip>,
    /// Gap above the island (Settings → Look), in island px.
    top: f64,
    /// The notifications card was opened from a notification: it stays
    /// until the island closes, even after the peek ends.
    notes_open: bool,
    /// island.json: which pop-ups are on, weather, calendar…
    prefs: IslandPrefs,
    /// A low-end computer: Performance "auto" keeps the light limits.
    low_end: bool,
    /// Unix time and UTC offset at the last `set_wall` (for calendar events).
    wall: f64,
    utc_offset: i64,
    /// The open Wi-Fi or Bluetooth list, a pressed entry, and requests.
    panel: Option<Panel>,
    conn_hit: Option<ConnHit>,
    /// Where the press on a list row began (a shelf row dragged far enough
    /// becomes a drag of its file).
    press_at: (f64, f64),
    conn_commands: Vec<ConnCommand>,
    ui_actions: Vec<UiAction>,
    scrub: Option<f64>,
    commands: Vec<MediaCommand>,
    /// When the pointer left an open island (auto-collapse timer).
    left_open_at: Option<f64>,
    demo: Demo,
    demo_step: usize,
    demo_next: f64,
    reduce_motion: bool,
    /// Input region while animating: start and end of the transition.
    anim_region: Rect,
    quit: bool,
    /// Latest wall-clock time (the clock), and 12/24-hour style.
    clock: Option<LocalTime>,
    h24: bool,
    /// What the system's language prefers (Settings → Look → Clock can override it).
    locale_h24: bool,
    /// The system's language, for the "auto" language setting ("" until
    /// told, which keeps tests in English).
    locale: String,
    /// Height of the card when the island last opened: content fades
    /// relative to it, so short cards (a device list) fade in fully too.
    open_h: f64,
    /// …and its width.
    open_w: f64,
    /// The last closed presentation (Compact or Minimal): its layout is
    /// used for compact content while the island opens or closes.
    closed: Presentation,
    /// The MacBook notch (width, height), when the island wraps one.
    notch: Option<(f64, f64)>,
    /// Scroll-to-switch: how far the live activities are rotated, the
    /// scroll accumulated towards the next step, and when the last step was.
    rotation: usize,
    scroll_acc: f64,
    last_switch: f64,
    live_count: usize,
    /// Synced lyrics for a song (`Track::key`; None: the song has none).
    lyrics: Option<(String, Option<Arc<islet_core::lyrics::Lyrics>>)>,
    /// Control Centre (the clock card) was opened from an activity's card.
    home: bool,
    /// The island's visibility (1 = shown). Below 1 only while the empty
    /// island hides until hovered.
    shown: Animated,
    /// How far the open list is scrolled, and scroll gathered towards the
    /// next row.
    list_scroll: usize,
    list_acc: f64,
    /// An app is fullscreen on the island's display: the island hides
    /// until the pointer comes to it.
    fullscreen: bool,
    /// The right-click menu is open; the island is hidden (until hovered)
    /// or pop-ups are paused until these times.
    menu: bool,
    hidden_until: Option<f64>,
    quiet_until: Option<f64>,
    /// Lyrics shown this many seconds later (negative: sooner), per song.
    lyrics_delay: std::collections::HashMap<String, f64>,
    /// The output volume and mute (for the card's slider), a level the
    /// slider asked for, and when (its own change shouldn't pop up the HUD).
    volume: Option<(f32, bool)>,
    volume_out: Option<f32>,
    volume_set_at: f64,
    /// The screen's brightness (0..=1), once the computer has told us; what
    /// the slider asked for; and when (so its own change shows no pop-up).
    brightness: Option<f32>,
    brightness_out: Option<f32>,
    brightness_set_at: f64,
    /// The Controls slider being dragged.
    tune: Option<content::Tune>,
    /// The tall volume or brightness pop-up's slider, while it is held.
    hud_drag: Option<content::Tune>,
    /// The outline is (or is shrinking back from) the tall pop-up, not a
    /// card opening: no card content shows in it.
    tall_hud: bool,
    /// Airplane mode, Do Not Disturb, the hotspot and power saving, once the system has said.
    airplane: Option<bool>,
    dnd: Option<bool>,
    hotspot: Option<bool>,
    saver: Option<bool>,
    /// The apps playing sound and their volumes (the Controls panel).
    mixer: Vec<islet_core::mixer::AppVolume>,
    /// The program the performance alert is about; the alert button being
    /// pressed; and programs not to mention again (name, until when).
    /// How worn the laptop's battery is, once read (the System panel).
    battery_health: Option<islet_core::sysmon::BatteryHealth>,
    hog: Option<islet_core::hog::Hog>,
    hog_press: Option<content::HogButton>,
    hog_ignored: Vec<(String, f64)>,
    /// Microphone requests (mute, read), and the call's second shown.
    mic_commands: Vec<MicCommand>,
    call_sec: i64,
    /// The call card's mute button is being pressed.
    /// Days in a row with a finished focus round, and whether to save it.
    streak: islet_core::streak::Streak,
    streak_dirty: bool,
    /// The pointer just left a hovered island that showed its status
    /// strip: the strip fades as the pill shrinks back.
    strip_linger: bool,
    /// The small island is showing a notification (to spring it in and out).
    note_up: bool,
    /// Where on its display the island sits.
    placement: islet_core::geometry::Placement,
    /// The app in front, as the system names it ("" until it says).
    front_app: String,
    /// The Wi-Fi state has been read once: from then on a new network is news.
    wifi_seen: bool,
    call_press: bool,
    /// A phone call's button being pressed.
    call_button: Option<CallButton>,
    /// What the island showed in the last hour (in memory only).
    rewind: islet_core::rewind::Rewind,
    /// What could be picked up from the phone, and when it said so.
    phone_handoff: Option<(islet_core::phone::Handoff, f64)>,
    /// What the phone's desk remote last heard, and when.
    desk_sent: Option<(islet_core::phone::Desk, f64)>,
    /// Since when you've been away from the computer.
    away_since: Option<f64>,
    /// The Join button being pressed on the agenda card (its link).
    join_press: Option<String>,
}

impl App {
    pub fn new(demo: Demo, reduce_motion: bool) -> Self {
        let (w, h, r) = target_size(Presentation::Idle, None);
        let s = Spring::new(0.5, 0.8);
        let mut app = Self {
            island: Island::new(),
            activities: Activities::new(),
            w: Animated::new(w, s),
            h: Animated::new(h, s),
            r: Animated::new(r, s),
            bubble: Animated::new(0.0, s),
            hovered: false,
            hover_since: None,
            press: None,
            control: None,
            nav_control: None,
            nav_actions: Vec::new(),
            alarms: AlarmClock::new(),
            alarm_control: None,
            alarm_out: Vec::new(),
            pending_peek: false,
            timer: None,
            timer_last: None,
            timer_ringing: false,
            timer_control: None,
            timer_sec: -1,
            stopwatch: None,
            stopwatch_control: None,
            stopwatch_shown: -1,
            shelf: Vec::new(),
            dragging: false,
            drag_opened: false,
            shelf_dirty: false,
            todo: Default::default(),
            todo_dirty: false,
            timetable: Default::default(),
            lessons_day: i64::MIN,
            soon: Vec::new(),
            sleep_at: None,
            quick: content::QUICK_DEFAULT,
            pointer: (f64::NAN, f64::NAN),
            cc_photo: None,
            cal_view: None,
            clip: Default::default(),
            clip_out: Vec::new(),
            top: TOP_GAP,
            notes_open: false,
            prefs: IslandPrefs::default(),
            low_end: false,
            wall: 0.0,
            utc_offset: 0,
            panel: None,
            conn_hit: None,
            press_at: (0.0, 0.0),
            conn_commands: Vec::new(),
            ui_actions: Vec::new(),
            scrub: None,
            commands: Vec::new(),
            left_open_at: None,
            demo,
            demo_step: 0,
            demo_next: demo.period(),
            reduce_motion,
            anim_region: Rect::new(0.0, 0.0, 0.0, 0.0),
            quit: false,
            clock: None,
            h24: true,
            locale_h24: true,
            locale: String::new(),
            open_h: MEDIA_H,
            open_w: 372.0,
            closed: Presentation::Idle,
            notch: None,
            rotation: 0,
            scroll_acc: 0.0,
            last_switch: f64::NEG_INFINITY,
            live_count: 0,
            lyrics: None,
            home: false,
            shown: Animated::new(1.0, SHOW_SPRING),
            list_scroll: 0,
            list_acc: 0.0,
            fullscreen: false,
            menu: false,
            hidden_until: None,
            quiet_until: None,
            lyrics_delay: std::collections::HashMap::new(),
            volume: None,
            volume_out: None,
            volume_set_at: f64::NEG_INFINITY,
            brightness: None,
            brightness_out: None,
            mixer: Vec::new(),
            airplane: None,
            dnd: None,
            hotspot: None,
            saver: None,
            brightness_set_at: f64::NEG_INFINITY,
            tune: None,
            hud_drag: None,
            tall_hud: false,
            battery_health: None,
            hog: None,
            hog_press: None,
            hog_ignored: Vec::new(),
            mic_commands: Vec::new(),
            call_sec: -1,
            streak: Default::default(),
            streak_dirty: false,
            strip_linger: false,
            note_up: false,
            wifi_seen: false,
            front_app: String::new(),
            placement: Default::default(),
            call_press: false,
            call_button: None,
            rewind: islet_core::rewind::Rewind::default(),
            phone_handoff: None,
            desk_sent: None,
            away_since: None,
            join_press: None,
        };
        app.anim_region = app.target_bounds();
        app
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn presentation(&self) -> Presentation {
        self.island.presentation()
    }

    pub fn wants_quit(&self) -> bool {
        self.quit
    }

    /// The system's language ("es-MX"), for the "auto" language setting.
    pub fn set_locale(&mut self, locale: &str) {
        self.locale = locale.to_string();
        self.apply_language();
    }

    fn apply_language(&self) {
        islet_core::i18n::set_language(islet_core::i18n::resolve(&self.prefs.language, &self.locale));
    }

    pub fn set_clock_style(&mut self, h24: bool) {
        self.locale_h24 = h24;
        self.h24 = self.prefs.h24(h24);
    }

    /// Wrap a physical notch (width, height in logical px): idle becomes the
    /// notch itself, compact content sits either side of it and expanded
    /// content below it, and the top corners are square.
    pub fn set_notch(&mut self, notch: Option<(f64, f64)>, t: f64) {
        self.notch = notch;
        let p = self.island.presentation();
        let dims = self.target_dims(p, t);
        for (a, v) in [(&mut self.w, dims.0), (&mut self.h, dims.1), (&mut self.r, dims.2)] {
            a.snap(v);
        }
        self.anim_region = self.target_bounds();
    }

    /// Where expanded content goes: below the notch, if there is one.
    fn content_rect(&self, pill: Rect) -> Rect {
        match self.notch {
            Some((_, nh)) => Rect::new(pill.x, pill.y + nh, pill.w, (pill.h - nh).max(0.0)),
            None => pill,
        }
    }

    /// Activity cards start with a "Control Centre" button; their content
    /// goes below it.
    fn has_header(content: &OpenContent) -> bool {
        !matches!(content, OpenContent::Clock | OpenContent::Panel(_) | OpenContent::Alarm(_) | OpenContent::Menu)
    }

    /// Where an open card's own content goes (below the notch and header).
    fn card_rect(&self, t: f64) -> Rect {
        let cr = self.content_rect(self.settled_pill());
        if Self::has_header(&self.open_content(&self.live(t))) {
            content::below_header(cr)
        } else {
            cr
        }
    }

    /// Navigation buttons pressed since the last call (open Google Maps,
    /// open Waze, stop).
    pub fn take_nav_actions(&mut self) -> Vec<NavControl> {
        std::mem::take(&mut self.nav_actions)
    }

    /// Whether the navigation card is open (it refreshes more often then).
    pub fn nav_card_open(&self, t: f64) -> bool {
        self.island.presentation().is_open() && matches!(self.open_content(&self.live(t)), OpenContent::Nav(_))
    }

    /// The navigation button under (x, y) on an open navigation card.
    fn nav_control_at(&self, x: f64, y: f64, t: f64) -> Option<NavControl> {
        // The phone's directions have no buttons: its maps app runs them.
        if !self.nav_card_open(t) || self.activities.nav().is_some_and(|n| n.phone.is_some()) {
            return None;
        }
        let cr = self.card_rect(t);
        content::nav_controls(cr).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, c)| c)
    }

    /// The active trip, if any.
    pub fn nav_trip(&self) -> Option<&islet_core::nav::Trip> {
        self.activities.trip().map(|n| &n.trip)
    }

    /// Replace the alarm list (loaded from alarms.json).
    pub fn set_alarms(&mut self, alarms: Vec<Alarm>) {
        self.alarms.set_alarms(alarms);
    }

    /// Sound and persistence work for the main loop, since the last call.
    pub fn take_alarm_out(&mut self) -> Vec<AlarmOut> {
        std::mem::take(&mut self.alarm_out)
    }

    /// Stop the ringing alarm (Stop button, or `islet alarm stop`).
    pub fn stop_alarm(&mut self, t: f64) -> bool {
        if self.timer_ringing {
            self.timer_ringing = false;
            return self.end_ringing(t);
        }
        if !self.alarms.stop() {
            return false;
        }
        self.end_ringing(t)
    }

    /// Ring again in 9 minutes (a finished timer starts over instead).
    pub fn snooze_alarm(&mut self, t: f64) -> bool {
        if self.timer_ringing {
            self.timer_ringing = false;
            let changed = self.end_ringing(t);
            if let Some(cmd) = self.timer_last.clone() {
                self.timer_command(cmd, t);
            }
            return changed;
        }
        let Some(now) = self.clock else { return false };
        if !self.alarms.snooze(&now) {
            return false;
        }
        self.end_ringing(t)
    }

    /// The global shortcut / `islet toggle`: open the island, or close it.
    pub fn toggle(&mut self, t: f64) -> bool {
        if self.island.presentation().is_open() {
            self.signal(Signal::Escape, t)
        } else {
            self.signal(Signal::Click, t)
        }
    }

    fn end_ringing(&mut self, t: f64) -> bool {
        self.alarm_out.push(AlarmOut::Sound(false));
        let changed = self.report(Report::Alarm(None), t);
        if self.island.presentation().is_open() && self.activities.live(t).is_empty() {
            self.signal(Signal::Escape, t);
        }
        changed
    }

    fn alarm_events(&mut self, now: &LocalTime, t: f64) -> bool {
        let mut changed = false;
        for e in self.alarms.tick(now) {
            match e {
                AlarmEvent::Ring(a) => {
                    self.alarm_out.push(AlarmOut::Sound(true));
                    changed |= self.report(Report::Alarm(Some(a)), t);
                    // Like a phone's alarm screen: open the island to show it.
                    if !self.island.presentation().is_open() {
                        self.rotation = 0;
                        changed |= self.signal(Signal::Click, t);
                    }
                }
                AlarmEvent::TimedOut => {
                    self.alarm_out.push(AlarmOut::Sound(false));
                    changed |= self.report(Report::Alarm(None), t);
                }
                AlarmEvent::Finished(id) => self.alarm_out.push(AlarmOut::Disable(id)),
            }
        }
        changed
    }

    /// Start, pause, lap or reset the stopwatch.
    pub fn stopwatch_command(&mut self, cmd: StopwatchCommand, t: f64) -> bool {
        match (&mut self.stopwatch, cmd) {
            (None, StopwatchCommand::Start | StopwatchCommand::Resume) => self.stopwatch = Some(Stopwatch::started(t)),
            (Some(sw), StopwatchCommand::Start | StopwatchCommand::Resume) => sw.resume(t),
            (Some(sw), StopwatchCommand::Pause) => sw.pause(t),
            (Some(sw), StopwatchCommand::Lap) => sw.lap(t),
            (_, StopwatchCommand::Reset) => {
                self.stopwatch = None;
                if self.panel.is_none() && self.island.presentation().is_open() {
                    // Stay on the (now empty) stopwatch card.
                    self.panel = Some(Panel::Stopwatch);
                }
            }
            (None, _) => return false,
        }
        self.stopwatch_shown = -1;
        self.report(Report::Stopwatch(self.stopwatch.clone()), t)
    }

    /// The Lap/Reset or Start/Pause button under (x, y) on the stopwatch card.
    fn stopwatch_control_at(&self, x: f64, y: f64, t: f64) -> Option<StopwatchControl> {
        if !self.island.presentation().is_open()
            || !matches!(self.open_content(&self.live(t)), OpenContent::Stopwatch(_))
        {
            return None;
        }
        content::stopwatch_controls(self.card_rect(t)).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, c)| c)
    }

    /// Start, pause, resume or stop the timer.
    pub fn timer_command(&mut self, cmd: TimerCommand, t: f64) -> bool {
        match &cmd {
            TimerCommand::Start { secs, label } => {
                self.timer = Some(Timer::plain(*secs, label, t));
                self.timer_last = Some(cmd.clone());
            }
            TimerCommand::Focus { work, brk, rounds } => {
                self.timer = Some(Timer::focus(*work, *brk, *rounds, t));
                self.timer_last = Some(cmd.clone());
            }
            TimerCommand::Pause => {
                if let Some(tm) = &mut self.timer {
                    tm.pause(t);
                }
            }
            TimerCommand::Resume => {
                if let Some(tm) = &mut self.timer {
                    tm.resume(t);
                }
            }
            TimerCommand::Stop => {
                self.timer = None;
                if self.timer_ringing {
                    self.timer_ringing = false;
                    self.end_ringing(t);
                }
            }
        }
        self.timer_sec = -1;
        self.report(Report::Timer(self.timer.clone()), t)
    }

    /// The app clock fell `delta` seconds behind the wall clock (sleep):
    /// timers keep wall-clock time.
    pub fn clock_jumped(&mut self, delta: f64, t: f64) {
        if let Some(tm) = &mut self.timer {
            tm.shift(delta);
            self.report(Report::Timer(self.timer.clone()), t);
        }
    }

    fn timer_tick(&mut self, t: f64) -> bool {
        let today = islet_core::streak::day_of(self.wall as i64, self.utc_offset);
        let Some(tm) = &mut self.timer else { return false };
        let mut changed = false;
        while let Some(e) = tm.advance(t) {
            changed = true;
            // A focus round worked through to its end counts towards the streak.
            if tm.focus && matches!(e, TimerEvent::BreakStarted | TimerEvent::Done) {
                self.streak.record(today);
                self.streak_dirty = true;
            }
            match e {
                TimerEvent::BreakStarted | TimerEvent::WorkStarted(_) => {
                    self.alarm_out.push(AlarmOut::Chime);
                    // Show the new phase for a moment.
                    if !self.island.presentation().is_open() && self.activities.alarm().is_none() {
                        self.pending_peek = true;
                    }
                }
                TimerEvent::Done => break,
            }
        }
        if tm.running() || tm.remaining(t) > 0.0 {
            let sec = tm.remaining(t).ceil() as i64;
            changed |= sec != self.timer_sec;
            self.timer_sec = sec;
            let snapshot = self.timer.clone();
            if changed {
                self.activities.report(Report::Timer(snapshot), t);
            }
            return changed;
        }
        // Finished: ring like an alarm, with Repeat and Stop.
        let label = tm.label.clone();
        let focus = tm.focus;
        self.timer = None;
        self.activities.report(Report::Timer(None), t);
        let (hour, minute) = self.clock.map_or((0, 0), |c| (c.hour, c.minute));
        let title = if focus { tr("Focus session done").to_string() } else { tf("{} done", &[&label]) };
        let ring = Alarm { id: TIMER_ALARM_ID, hour, minute, label: title, days: 0, enabled: true };
        self.timer_ringing = true;
        self.alarm_out.push(AlarmOut::Sound(true));
        self.report(Report::Alarm(Some(ring)), t);
        if !self.island.presentation().is_open() {
            self.rotation = 0;
            self.signal(Signal::Click, t);
        }
        true
    }

    /// The Pause/Stop button under (x, y) on an open timer card.
    fn timer_control_at(&self, x: f64, y: f64, t: f64) -> Option<TimerControl> {
        if !self.island.presentation().is_open() {
            return None;
        }
        if !matches!(self.open_content(&self.live(t)), OpenContent::Timer(_)) {
            return None;
        }
        let cr = self.card_rect(t);
        content::timer_controls(cr).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, c)| c)
    }

    /// The Snooze/Stop button under (x, y) on an open alarm card.
    fn alarm_control_at(&self, x: f64, y: f64, t: f64) -> Option<AlarmControl> {
        if !self.island.presentation().is_open() {
            return None;
        }
        if !matches!(self.open_content(&self.live(t)), OpenContent::Alarm(_)) {
            return None;
        }
        let cr = self.content_rect(self.settled_pill());
        content::alarm_controls(cr).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, c)| c)
    }

    /// Wi-Fi / Bluetooth requests for the connectivity worker.
    /// Whether the system monitor panel is on screen (sample only then).
    pub fn sysmon_wanted(&self) -> bool {
        (self.panel == Some(Panel::System) && self.island.presentation().is_open())
            // The hovered island's status strip shows how busy the processor is.
            || (self.strip_allowed() && self.island.presentation() == Presentation::Peek)
    }

    /// The status strip can show: it is switched on, nothing is live, and
    /// there is no notch in the way.
    fn strip_allowed(&self) -> bool {
        self.prefs.hover_status && self.notch.is_none() && self.live_count == 0 && self.clock.is_some()
    }

    /// What the hovered, empty island shows beside the time: the weather,
    /// the laptop's battery, and how busy the processor is.
    fn status_items(&self) -> Vec<content::StatusItem> {
        use islet_render::elements::Icon;
        let mut v = Vec::new();
        if let Some(w) = self.activities.weather() {
            v.push(content::StatusItem {
                icon: content::sky_icon(w),
                text: islet_core::weather::format_temp(w.temp_c, self.prefs.fahrenheit),
                color: content::WHITE,
            });
        }
        if let Some(b) = self.activities.laptop() {
            // Yellow while power saving is on, as phones show it.
            let color = if b.charging {
                content::GREEN
            } else if self.saver == Some(true) {
                content::YELLOW
            } else if b.percent <= 20 {
                content::RED
            } else {
                content::WHITE
            };
            v.push(content::StatusItem { icon: Icon::Battery(b.percent), text: format!("{}%", b.percent), color });
        }
        if let Some(s) = self.activities.system() {
            let pct = (s.cpu.clamp(0.0, 1.0) * 100.0).round() as u8;
            let color = if pct >= 90 { content::ORANGE } else { content::WHITE };
            v.push(content::StatusItem { icon: Icon::Gauge, text: format!("{pct}%"), color });
        }
        v
    }

    /// How visible the status strip is: it grows in with the hovered pill
    /// and fades as the pill shrinks back.
    fn strip_opacity(&self, t: f64) -> f32 {
        let p = self.island.presentation();
        let on = p == Presentation::Peek || (p == Presentation::Idle && self.strip_linger);
        if !on || !self.strip_allowed() || self.shown.value(t) < 0.01 {
            return 0.0;
        }
        let full = content::status_width(self.status_items().len());
        if full <= IDLE_W + 12.0 {
            return 0.0;
        }
        let r = self.pill_rect(t);
        (smooth((r.w - IDLE_W - 12.0) / (full - IDLE_W - 12.0)) * smooth((60.0 - r.h) / 16.0)) as f32
    }

    pub fn take_conn_commands(&mut self) -> Vec<ConnCommand> {
        std::mem::take(&mut self.conn_commands)
    }

    pub fn set_shelf(&mut self, items: Vec<islet_core::shelf::ShelfItem>) {
        self.shelf = items;
    }

    /// The shelf, if it changed since the last call (to save it).
    pub fn take_shelf_changes(&mut self) -> Option<Vec<islet_core::shelf::ShelfItem>> {
        std::mem::take(&mut self.shelf_dirty).then(|| self.shelf.clone())
    }

    pub fn set_todo(&mut self, todo: islet_core::todo::Todo) {
        self.todo = todo;
    }

    /// "Do not disturb while focusing" is on and a focus work round is
    /// running. Breaks, and a paused session, let pop-ups through.
    fn focusing(&self) -> bool {
        self.prefs.focus_quiet
            && self
                .timer
                .as_ref()
                .is_some_and(|tm| tm.focus && tm.running() && tm.phase == islet_core::timer::Phase::Work)
    }

    /// The class timetable (timetable.json).
    pub fn set_timetable(&mut self, timetable: islet_core::timetable::Timetable, t: f64) -> bool {
        self.timetable = timetable;
        self.refresh_soon();
        self.update_up_next(t)
    }

    /// The local day (since 1970) on the wall clock.
    fn today(&self) -> i64 {
        islet_core::streak::day_of(self.wall as i64, self.utc_offset)
    }

    /// Lay the week's lessons out beside the calendar's events.
    fn refresh_soon(&mut self) {
        self.lessons_day = self.today();
        let mut soon = self.activities.calendar().to_vec();
        // Yesterday too, for a lesson that runs past midnight.
        soon.extend(self.timetable.events(self.lessons_day - 1, 9, self.utc_offset));
        soon.sort_by_key(|e| (e.start, e.end));
        self.soon = soon;
    }

    /// "Maths in 25 min", "Free 45 min · then Physics": the clock card's line.
    fn class_line(&self) -> Option<String> {
        let local = self.wall as i64 + self.utc_offset;
        let weekday = islet_core::timetable::weekday_of_day(local.div_euclid(86_400));
        self.timetable.line(weekday, (local.rem_euclid(86_400) / 60) as u16, self.h24)
    }

    /// The focus streak as saved (focus.json).
    pub fn set_streak(&mut self, streak: islet_core::streak::Streak) {
        self.streak = streak;
    }

    /// The streak after a focus round was finished, to save.
    pub fn take_streak_changes(&mut self) -> Option<islet_core::streak::Streak> {
        std::mem::take(&mut self.streak_dirty).then_some(self.streak)
    }

    /// "3 days in a row", for the focus card.
    fn streak_label(&self) -> Option<String> {
        self.streak.label(islet_core::streak::day_of(self.wall as i64, self.utc_offset))
    }

    /// The to-do list after a tick or removal on the island, to save.
    pub fn take_todo_changes(&mut self) -> Option<islet_core::todo::Todo> {
        std::mem::take(&mut self.todo_dirty).then(|| self.todo.clone())
    }

    /// Files were dropped on the island: (path, is a folder).
    pub fn drop_files(&mut self, dropped: Vec<(String, bool)>, t: f64) -> bool {
        let room = self.limits().shelf;
        islet_core::shelf::add(&mut self.shelf, &dropped, room);
        self.shelf_dirty = true;
        self.dragging = false;
        self.drag_opened = false;
        self.panel = Some(Panel::Shelf);
        if !self.island.presentation().is_open() {
            self.signal(Signal::Click, t);
        }
        // Show what landed, then close by itself unless the pointer is on it.
        if !self.hovered {
            self.left_open_at = Some(t);
        }
        self.sync_live(t);
        true
    }

    fn drag_over(&mut self, x: f64, y: f64, t: f64) -> bool {
        let open = self.island.presentation().is_open();
        let over = self.hit(x, y, t) || (open && x.is_finite() && self.bounds(t).inflate(8.0).contains(x, y));
        if over == self.dragging {
            return false;
        }
        self.dragging = over;
        if over {
            self.panel = Some(Panel::Shelf);
            if !open {
                self.drag_opened = true;
                self.signal(Signal::Click, t);
            }
            self.left_open_at = None;
        } else if std::mem::take(&mut self.drag_opened) {
            self.signal(Signal::Escape, t);
        }
        self.sync_live(t);
        true
    }

    /// Links and Settings pages to open.
    pub fn take_ui_actions(&mut self) -> Vec<UiAction> {
        std::mem::take(&mut self.ui_actions)
    }

    /// The clock-card button or list entry under (x, y).
    fn conn_hit_at(&self, x: f64, y: f64, t: f64) -> Option<ConnHit> {
        if !self.island.presentation().is_open() {
            return None;
        }
        let cr = self.content_rect(self.settled_pill());
        let c = self.activities.connectivity();
        let open = self.open_content(&self.live(t));
        if Self::has_header(&open) && content::home_button(cr).contains(x, y) {
            return Some(ConnHit::Home);
        }
        if matches!(open, OpenContent::Clock) && self.home && content::return_button(cr).contains(x, y) {
            return Some(ConnHit::Return);
        }
        if matches!(open, OpenContent::Clock) && content::cc_notes_button(cr).contains(x, y) {
            return Some(ConnHit::Open(Panel::Rewind));
        }
        if let OpenContent::Panel(_) = open {
            if content::back_button(cr).contains(x, y) {
                return Some(ConnHit::Back);
            }
        }
        if let OpenContent::Menu = open {
            let items = self.menu_items(t);
            let rows = content::menu_rows(cr, items.len());
            let i = rows.iter().position(|r| r.contains(x, y))?;
            if items[i].action == content::MenuAction::LyricsTiming {
                let (minus, plus) = content::menu_stepper(rows[i]);
                return if minus.contains(x, y) {
                    Some(ConnHit::LyricsShift(-1))
                } else if plus.contains(x, y) {
                    Some(ConnHit::LyricsShift(1))
                } else {
                    None
                };
            }
            return Some(ConnHit::Menu(i));
        }
        match open {
            OpenContent::Clock => content::clock_chips(cr, self.clock_row())
                .into_iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|(_, p)| ConnHit::Open(p))
                .or_else(|| {
                    content::quick_row(cr, self.clock_row())
                        .into_iter()
                        .find(|(r, _)| r.contains(x, y))
                        .map(|(_, q)| ConnHit::Quick(q))
                }),
            OpenContent::Notes
                if self.phone_note().is_some()
                    && content::notes_clear_button(content::below_header(cr)).contains(x, y) =>
            {
                Some(ConnHit::ClearNote)
            }
            OpenContent::Notes => content::quick_reply_chips(
                content::below_header(cr),
                &self.reply_chips(),
                self.reply_target().is_some(),
                self.activities.notes().count(),
            )
            .into_iter()
            .position(|r| r.contains(x, y))
            .map(ConnHit::QuickReply),
            OpenContent::Panel(Panel::Calendar) => content::calendar_arrows(cr)
                .into_iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|(_, dir)| ConnHit::Month(dir))
                .or_else(|| content::list_header(cr).contains(x, y).then_some(ConnHit::Back)),
            OpenContent::Panel(Panel::Controls) => {
                if content::dark_mode_button(cr, self.tune_count()).contains(x, y) {
                    Some(ConnHit::DarkMode)
                } else {
                    content::list_header(cr).contains(x, y).then_some(ConnHit::Back)
                }
            }
            OpenContent::Panel(p) => {
                let (total, footer) = self.panel_list(p);
                let scroll = self.scroll_of(p);
                let rows = content::shown_rows(total, scroll, footer.is_some());
                let has_radio = match p {
                    Panel::Wifi => c.wifi.available,
                    Panel::Bluetooth => c.bt.available,
                    _ => false,
                };
                if has_radio && content::power_switch_hit(cr).contains(x, y) {
                    return Some(ConnHit::Power);
                }
                if content::list_header(cr).contains(x, y) {
                    return Some(ConnHit::Back);
                }
                let list = content::list_rows(cr, rows);
                if let Some(i) = list.iter().position(|r| r.contains(x, y)) {
                    if matches!(p, Panel::Shelf | Panel::Todo) && content::shelf_remove_hit(list[i], x) {
                        return Some(ConnHit::Remove(i + scroll));
                    }
                    return Some(ConnHit::Row(i + scroll));
                }
                (footer.is_some_and(|(_, button)| button) && content::list_footer(cr, rows).contains(x, y))
                    .then_some(ConnHit::Footer)
            }
            _ => None,
        }
    }

    /// Is the paired phone connected (its battery shows)?
    fn phone_here(&self) -> bool {
        self.activities.devices().iter().any(|d| d.id == islet_core::phone::PHONE_DEVICE)
    }

    /// The quick replies offered under the phone's messages.
    fn quick_replies(&self) -> Vec<String> {
        let own: Vec<String> = self
            .prefs
            .phone_replies
            .iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .take(islet_core::prefs::MAX_REPLIES)
            .collect();
        if own.is_empty() {
            islet_core::prefs::PHONE_REPLIES.iter().map(|r| tr(r).to_string()).collect()
        } else {
            own
        }
    }

    /// The chips under the phone's newest message: the quick replies, then
    /// "Type…" for a reply of your own.
    fn reply_chips(&self) -> Vec<String> {
        let mut v = self.quick_replies();
        v.push(tr("Type…").to_string());
        v
    }

    /// The newest notification, when it came from the phone: its id there.
    fn phone_note(&self) -> Option<String> {
        self.activities.notes().next().and_then(|n| n.phone.clone())
    }

    /// The newest notification, when it is the phone's and can be answered: its id.
    pub fn reply_target(&self) -> Option<String> {
        self.activities.notes().next().and_then(|n| n.reply.clone())
    }

    /// Answer the phone's message `id`, once.
    pub fn send_reply(&mut self, id: String, text: String) {
        self.activities.answered(&id);
        self.ui_actions.push(UiAction::Phone(islet_core::phone::ToPhone::Reply { id, text }));
    }

    /// Something for the phone couldn't go: it isn't connected.
    pub fn phone_unreachable(&mut self, t: f64) -> bool {
        self.report(
            Report::Notification(islet_core::activity::Note {
                app: "Islet".into(),
                summary: tr("Your phone isn't connected").into(),
                body: tr("Open Islet on the phone, on the same Wi-Fi as this computer.").into(),
                reply: None,
                phone: None,
            }),
            t,
        )
    }

    /// A tap on a Rewind entry: answer the message, copy the words, or open the file.
    fn rewind_act(&mut self, act: islet_core::rewind::Act, t: f64) {
        use islet_core::rewind::Act;
        match act {
            Act::Reply(id) => self.ui_actions.push(UiAction::Settings(format!("reply:{id}"))),
            Act::Copy(text) => self.ui_actions.push(UiAction::CopyText(text)),
            Act::Open(path) => self.ui_actions.push(UiAction::Path(path)),
        }
        self.signal(Signal::Escape, t);
    }

    /// Open the Rewind list.
    fn open_rewind(&mut self, t: f64) -> bool {
        self.menu = false;
        self.panel = Some(Panel::Rewind);
        self.list_scroll = 0;
        if !self.island.presentation().is_open() {
            self.signal(Signal::Click, t);
        }
        self.sync_live(t);
        true
    }

    /// Remember what a report put on the island, for Rewind.
    fn remember(&mut self, r: &Report, t: f64) {
        use islet_core::rewind::{Act, Kind};
        match r {
            Report::Notification(n) => {
                let act = match &n.reply {
                    Some(id) => Act::Reply(id.clone()),
                    None => Act::Copy(format!("{}\n{}", n.summary, n.body).trim().to_string()),
                };
                self.rewind.add(Kind::Message, &n.summary, n.body.lines().next().unwrap_or(""), act, t);
            }
            Report::Media(Some(m)) | Report::RemoteMedia(Some(m)) if m.playing => {
                let words = if m.artist.is_empty() { m.title.clone() } else { format!("{} – {}", m.title, m.artist) };
                self.rewind.add(Kind::Song, &m.title, &m.artist, Act::Copy(words), t);
            }
            Report::Shared(from, text) => {
                self.rewind.add(Kind::Copied, text.lines().next().unwrap_or(""), from, Act::Copy(text.clone()), t);
            }
            Report::PhoneNav(Some(d)) => {
                let words = format!("{} {}", d.next, d.detail).trim().to_string();
                self.rewind.add(Kind::Directions, &d.next, &d.detail, Act::Copy(words), t);
            }
            Report::PhoneCall(Some(c)) if c.ringing => {
                self.rewind.add(Kind::Call, &c.name, &c.phone, Act::Copy(c.name.clone()), t);
            }
            Report::PhonePhoto { path, name, .. } => {
                self.rewind.add(Kind::Photo, name, tr("From your phone"), Act::Open(path.clone()), t);
            }
            _ => {}
        }
    }

    /// What the phone's desk remote shows: the computer's own music, its
    /// call, the next event and the timer.
    pub fn desk(&self, t: f64) -> islet_core::phone::Desk {
        let mut d = islet_core::phone::Desk::default();
        if let Some(m) = self.activities.media().filter(|m| m.source != crate::providers::phone::SOURCE) {
            (d.music, d.artist, d.playing) = (m.title.clone(), m.artist.clone(), m.playing);
        }
        if let Some(c) = self.activities.call() {
            d.call = content::call_title(c).to_string();
            d.muted = c.muted == Some(true);
        }
        if let Some((summary, starts)) = self.live(t).iter().find_map(|l| match l {
            Live::Event { event, starts_at } => Some((event.summary.clone(), *starts_at)),
            _ => None,
        }) {
            (d.next, d.next_in) = (summary, (starts - t).max(0.0).round());
        }
        if let Some(tm) = &self.timer {
            (d.timer, d.timer_left, d.timer_running) = (tm.title(), tm.remaining(t).round(), tm.running());
        }
        d
    }

    /// Tell the phone's desk remote what changed (and once a minute anyway,
    /// so its countdowns stay right). Only while a phone is connected.
    fn push_desk(&mut self, t: f64) {
        if !self.phone_here() {
            self.desk_sent = None;
            return;
        }
        let d = self.desk(t);
        // The countdowns move by themselves on the phone: not news.
        let same = |a: &islet_core::phone::Desk, b: &islet_core::phone::Desk| {
            islet_core::phone::Desk { next_in: 0.0, timer_left: 0.0, ..a.clone() }
                == islet_core::phone::Desk { next_in: 0.0, timer_left: 0.0, ..b.clone() }
        };
        let stale = self.desk_sent.as_ref().is_none_or(|(old, at)| !same(old, &d) || t - at >= 60.0);
        if stale {
            self.desk_sent = Some((d.clone(), t));
            self.ui_actions.push(UiAction::Phone(islet_core::phone::ToPhone::Desk(d)));
        }
    }

    /// What the computer was doing, for the phone to pick up.
    pub fn handoff(&self, t: f64) -> islet_core::phone::Handoff {
        let mut h = islet_core::phone::Handoff::default();
        if let Some(tm) = self.timer.as_ref().filter(|tm| tm.remaining(t) > 5.0) {
            (h.timer, h.timer_left, h.timer_running) = (tm.title(), tm.remaining(t).round(), tm.running());
        }
        if let Some(m) = self.activities.media().filter(|m| m.source != crate::providers::phone::SOURCE) {
            (h.song, h.artist) = (m.title.clone(), m.artist.clone());
        }
        // The newest thing copied, when it is a web page.
        if let Some(islet_core::clipboard::Clip::Text(text)) = self.clip.items().next() {
            let link = text.trim();
            if link.starts_with("https://") && !link.contains(char::is_whitespace) && link.len() <= 2000 {
                h.link = link.to_string();
            }
        }
        h
    }

    /// Away a few minutes: the phone gets what was going on here. Back: what
    /// the phone was doing meanwhile is offered here.
    fn away(&mut self, away: bool, t: f64) -> bool {
        if away {
            self.away_since = Some(t);
            let h = self.handoff(t);
            if !h.is_empty() && self.phone_here() {
                self.ui_actions.push(UiAction::Phone(islet_core::phone::ToPhone::Handoff(h)));
            }
            return false;
        }
        let Some(since) = self.away_since.take() else { return false };
        let fresh = self.phone_handoff.as_ref().is_some_and(|(_, at)| *at >= since && t - at < PICKUP_SECS);
        if !fresh {
            return false;
        }
        self.menu = false;
        self.panel = Some(Panel::Pickup);
        if !self.island.presentation().is_open() {
            self.signal(Signal::Click, t);
        }
        if !self.hovered {
            self.left_open_at = Some(t);
        }
        self.sync_live(t);
        true
    }

    /// The rows of the "pick up from your phone" list: (icon, title, detail, what a tap does).
    fn pickup_rows(&self) -> Vec<(Icon, String, String, PickUp)> {
        let Some((h, _)) = &self.phone_handoff else { return Vec::new() };
        let mut v = Vec::new();
        if !h.timer.is_empty() {
            let left = islet_core::timer::format_countdown(h.timer_left);
            v.push((
                Icon::Stopwatch,
                h.timer.clone(),
                tf("{} left", &[&left]),
                PickUp::Timer(h.timer_left, h.timer.clone()),
            ));
        }
        if !h.song.is_empty() {
            let words = if h.artist.is_empty() { h.song.clone() } else { format!("{} – {}", h.song, h.artist) };
            v.push((Icon::Music, h.song.clone(), h.artist.clone(), PickUp::Copy(words)));
        }
        if !h.link.is_empty() {
            v.push((Icon::Navigation, h.link.clone(), String::new(), PickUp::Open(h.link.clone())));
        }
        if !h.note.is_empty() {
            v.push((
                Icon::Checklist,
                h.note.lines().next().unwrap_or("").to_string(),
                String::new(),
                PickUp::Copy(h.note.clone()),
            ));
        }
        v
    }

    fn pickup_act(&mut self, i: usize, t: f64) {
        let Some((_, _, _, act)) = self.pickup_rows().into_iter().nth(i) else { return };
        match act {
            PickUp::Timer(secs, label) => {
                self.timer_command(TimerCommand::Start { secs, label }, t);
            }
            PickUp::Copy(text) => self.ui_actions.push(UiAction::CopyText(text)),
            PickUp::Open(url) => self.ui_actions.push(UiAction::Url(url)),
        }
        self.phone_handoff = None;
        self.signal(Signal::Escape, t);
    }

    /// A button on the phone's desk remote: the same as pressing it here.
    fn remote(&mut self, action: &str, t: f64) -> bool {
        match action {
            "mute" if self.activities.call().is_some() => self.toggle_mic(t),
            "play_pause" => {
                self.commands.push(MediaCommand::PlayPause);
                true
            }
            "next" => {
                self.commands.push(MediaCommand::Next);
                true
            }
            "previous" => {
                self.commands.push(MediaCommand::Previous);
                true
            }
            "timer" => match self.timer.as_ref().map(|tm| tm.running()) {
                Some(true) => self.timer_command(TimerCommand::Pause, t),
                Some(false) => self.timer_command(TimerCommand::Resume, t),
                None => false,
            },
            _ => false,
        }
    }

    /// The right-click menu's rows, as they stand now.
    fn menu_items(&self, t: f64) -> Vec<content::MenuItem> {
        use content::{MenuAction, MenuItem};
        use islet_render::elements::Icon;
        let left = |until: f64| tf("{} min left", &[&(((until - t) / 60.0).ceil().max(1.0) as i64)]);
        let item =
            |action, icon, label: &str| MenuItem { action, icon, label: label.to_string(), detail: None, switch: None };
        let mut v = vec![item(MenuAction::Settings, Icon::Controls, tr("Islet Settings"))];
        if !self.rewind.is_empty() {
            let n = self.rewind.len();
            v.push(MenuItem { detail: Some(n.to_string()), ..item(MenuAction::Rewind, Icon::History, tr("Rewind")) });
        }
        v.push(match self.hidden_until {
            Some(h) => {
                MenuItem { detail: Some(left(h)), ..item(MenuAction::Hide, Icon::Moon, tr("Show the island again")) }
            }
            None => item(MenuAction::Hide, Icon::Moon, tr("Hide for an hour")),
        });
        v.push(match self.quiet_until.filter(|q| t < *q) {
            Some(q) => {
                MenuItem { detail: Some(left(q)), ..item(MenuAction::Quiet, Icon::Bell(0), tr("Resume pop-ups")) }
            }
            None => item(MenuAction::Quiet, Icon::Bell(0), tr("Pause pop-ups for an hour")),
        });
        v.push(MenuItem { switch: Some(self.prefs.lyrics), ..item(MenuAction::Lyrics, Icon::Music, tr("Lyrics")) });
        if self.song_lyrics().is_some() {
            let d = self.song_key().and_then(|k| self.lyrics_delay.get(&k).copied()).unwrap_or(0.0);
            let detail = if d == 0.0 { tr("On time").to_string() } else { format!("{d:+.1} s") };
            v.push(MenuItem {
                detail: Some(detail),
                ..item(MenuAction::LyricsTiming, Icon::Music, tr("Lyrics timing"))
            });
        }
        // The sleep timer: offered while something plays (or one is set).
        if self.sleep_at.is_some() || self.activities.media().is_some_and(|m| m.playing) {
            let detail = self.sleep_at.map_or(tr("Off").to_string(), left);
            v.push(MenuItem { detail: Some(detail), ..item(MenuAction::Sleep, Icon::Moon, tr("Sleep timer")) });
        }
        if self.phone_here() {
            v.push(item(MenuAction::RingPhone, Icon::Phone, tr("Ring my phone")));
        }
        // Your first shortcuts, in the rows that are left.
        let room = content::MENU_MAX_ROWS.saturating_sub(v.len() + 1).min(2);
        for (i, sc) in self.prefs.shortcuts.iter().enumerate().take(room) {
            v.push(item(MenuAction::Shortcut(i as u8), Icon::Bolt, &sc.name));
        }
        v.push(item(MenuAction::Quit, Icon::Close, tr("Quit Islet")));
        v
    }

    fn menu_act(&mut self, i: usize, t: f64) -> bool {
        use content::MenuAction;
        let Some(item) = self.menu_items(t).into_iter().nth(i) else { return false };
        match item.action {
            MenuAction::Settings => {
                self.ui_actions.push(UiAction::Settings("general".into()));
                self.menu = false;
                self.signal(Signal::Escape, t);
            }
            MenuAction::Rewind => return self.open_rewind(t),
            MenuAction::RingPhone => {
                self.ui_actions.push(UiAction::Phone(islet_core::phone::ToPhone::Ring));
                self.menu = false;
                self.signal(Signal::Escape, t);
            }
            MenuAction::Hide => {
                self.hidden_until = if self.hidden_until.is_some() { None } else { Some(t + QUIET_SECS) };
                self.menu = false;
                self.signal(Signal::Escape, t);
                self.update_shown(t);
            }
            MenuAction::Quiet => {
                self.quiet_until = if self.quiet_until.is_some_and(|q| t < q) { None } else { Some(t + QUIET_SECS) };
            }
            MenuAction::Lyrics => {
                let on = !self.prefs.lyrics;
                self.prefs.lyrics = on;
                if !on {
                    self.lyrics = None;
                }
                self.ui_actions.push(UiAction::SetSwitch("lyrics", on));
            }
            MenuAction::LyricsTiming => {}
            MenuAction::Sleep => {
                // Each tap picks the next length; after the longest, off.
                let steps = content::SLEEP_MINUTES;
                let now = self.sleep_at.map(|at| ((at - t) / 60.0).ceil() as u32);
                let next = match now {
                    None => Some(steps[0]),
                    Some(left) => steps.iter().copied().find(|m| *m > left),
                };
                self.sleep_at = next.map(|m| t + f64::from(m) * 60.0);
            }
            MenuAction::Shortcut(i) => {
                if let Some(sc) = self.prefs.shortcuts.get(usize::from(i)) {
                    self.ui_actions.push(UiAction::Shortcut(sc.target.clone()));
                }
                return self.signal(Signal::Escape, t);
            }
            MenuAction::Quit => self.quit = true,
        }
        self.sync_live(t);
        true
    }

    /// Is (x, y) on the call card's mute button?
    fn call_mute_at(&self, x: f64, y: f64, t: f64) -> bool {
        self.island.presentation().is_open()
            && matches!(self.open_content(&self.live(t)), OpenContent::Call(c) if c.phone.is_none())
            && content::call_mute_button(self.card_rect(t)).contains(x, y)
    }

    /// The phone call's button (answer, decline, hang up) under (x, y).
    fn call_button_at(&self, x: f64, y: f64, t: f64) -> Option<CallButton> {
        if !self.island.presentation().is_open() {
            return None;
        }
        let OpenContent::Call(Call { phone: Some(pc), .. }) = self.open_content(&self.live(t)) else { return None };
        content::phone_call_buttons(self.card_rect(t), &pc).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, b)| b)
    }

    /// A call on the paired phone started, was answered or ended: it opens
    /// the island while it rings, and the card goes when the call does.
    fn phone_call_changed(&mut self, r: Report, t: f64) -> bool {
        let ringing = |c: Option<&Call>| c.and_then(|c| c.phone.as_ref()).is_some_and(|p| p.ringing);
        let was_ringing = ringing(self.activities.phone_call());
        let was_shown = self.island.presentation().is_open()
            && matches!(self.open_content(&self.live(t)), OpenContent::Call(Call { phone: Some(_), .. }));
        let changed = self.activities.report(r, t);
        let mut redraw = self.sync_live(t) || changed;
        let now = self.activities.phone_call().cloned();
        match now {
            Some(_) if ringing(now.as_ref()) && !was_ringing && !self.island.presentation().is_open() => {
                self.home = false;
                self.panel = None;
                redraw |= self.signal(Signal::Click, t);
            }
            // Answered: the card steps back to the small island in a moment.
            Some(_) if was_ringing && !ringing(now.as_ref()) && !self.hovered => self.left_open_at = Some(t),
            None if was_shown => redraw |= self.signal(Signal::Escape, t),
            _ => {}
        }
        redraw
    }

    /// Mute or unmute the microphone: shown at once, applied by the OS.
    fn toggle_mic(&mut self, t: f64) -> bool {
        let Some(c) = self.activities.call() else { return false };
        let muted = !c.muted.unwrap_or(false);
        self.mic_commands.push(MicCommand::Set(muted));
        self.activities.report(Report::MicMuted(muted), t);
        true
    }

    /// Microphone requests for the main loop: read the mute switch when a
    /// call starts, set it from the mute button.
    pub fn take_mic_commands(&mut self) -> Vec<MicCommand> {
        std::mem::take(&mut self.mic_commands)
    }

    /// Whether a call (the microphone in use) is going on.
    pub fn call_active(&self) -> bool {
        self.prefs.calls && self.activities.call().is_some()
    }

    /// The volume slider dragged to x: show it at once and ask for it.
    fn volume_from(&mut self, x: f64, t: f64) -> bool {
        let level = content::volume_fraction(self.card_rect(t), x);
        self.volume = Some((level, false));
        self.volume_out = Some(level);
        self.volume_set_at = t;
        true
    }

    /// The level the volume slider asked for since the last call.
    pub fn take_volume(&mut self) -> Option<f32> {
        self.volume_out.take()
    }

    /// A program is hogging the processor or the memory (or no longer):
    /// show it as an activity, unless the user said to leave that one be.
    fn set_hog(&mut self, hog: Option<islet_core::hog::Hog>, t: f64) -> bool {
        use islet_core::activity::Custom;
        self.hog_ignored.retain(|(_, until)| t < *until);
        let hog = hog.filter(|h| !self.hog_ignored.iter().any(|(name, _)| *name == h.name));
        let report = match &hog {
            Some(h) => Report::Custom(Custom {
                id: content::HOG_ID.into(),
                title: h.name.clone(),
                subtitle: h.describe(),
                progress: Some(h.share()),
                color: Some(content::ORANGE),
                open: None,
                image: None,
            }),
            None => Report::CustomEnded(content::HOG_ID.into()),
        };
        self.hog = hog;
        let changed = self.activities.report(report, t);
        self.sync_live(t) || changed
    }

    /// The alert button under (x, y), while its card is open.
    fn hog_button_at(&self, x: f64, y: f64, t: f64) -> Option<content::HogButton> {
        if !self.island.presentation().is_open() || !self.hog_card(&self.open_content(&self.live(t))) {
            return None;
        }
        content::hog_buttons(self.card_rect(t)).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, b)| b)
    }

    fn hog_card(&self, open: &OpenContent<'_>) -> bool {
        matches!(open, OpenContent::Custom(c) if c.id == content::HOG_ID)
    }

    /// Close the program (it is asked politely, so it can save), or leave
    /// it alone: either way it isn't mentioned again for a while.
    fn hog_act(&mut self, b: content::HogButton, t: f64) -> bool {
        let Some(h) = self.hog.take() else { return false };
        let quiet = match b {
            content::HogButton::Close => {
                self.ui_actions.push(UiAction::CloseProgram(h.pid));
                10.0 * 60.0
            }
            // "Ignore" lasts until Islet restarts, near enough.
            content::HogButton::Ignore => 12.0 * 3600.0,
        };
        self.hog_ignored.push((h.name, t + quiet));
        self.set_hog(None, t);
        self.signal(Signal::Escape, t);
        true
    }

    /// The brightness its slider was let go at, since the last call.
    pub fn take_brightness(&mut self) -> Option<f32> {
        self.brightness_out.take()
    }

    /// A shelf row pressed and dragged a few pixels: hand its file to the
    /// system's drag-and-drop (the press no longer opens it).
    fn drags_shelf_row(&mut self, x: f64, y: f64) -> bool {
        const START: f64 = 6.0;
        let Some(ConnHit::Row(i)) = self.conn_hit else { return false };
        if self.panel != Some(Panel::Shelf) || (x - self.press_at.0).hypot(y - self.press_at.1) < START {
            return false;
        }
        let Some(item) = self.shelf.get(i) else { return false };
        self.ui_actions.push(UiAction::DragOut(vec![item.path.clone()]));
        self.conn_hit = None;
        true
    }

    /// The small icons the empty island shows: airplane mode, then Do Not
    /// Disturb, while they're on.
    fn mode_icons(&self) -> Vec<Icon> {
        if !self.prefs.mode_indicators {
            return Vec::new();
        }
        let mut v = Vec::new();
        if self.airplane == Some(true) {
            v.push(Icon::Airplane);
        }
        if self.dnd == Some(true) {
            v.push(Icon::Moon);
        }
        if self.hotspot == Some(true) {
            v.push(Icon::Hotspot);
        }
        if self.saver == Some(true) {
            v.push(Icon::Leaf);
        }
        v
    }

    /// How visible the mode icons are: on the empty, closed island, and
    /// out of the way while the hover strip grows in.
    fn mode_opacity(&self, live: &[Live], p: Rect, strip: f32) -> f32 {
        if live.is_empty() && p.h < 60.0 {
            (1.0 - strip * 4.0).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The width the mode icons add to the empty island.
    fn mode_room(&self) -> f64 {
        match self.mode_icons().len() {
            0 => 0.0,
            n => f64::from(content::mode_icons_width(n)),
        }
    }

    /// How many sliders the Controls panel has to show.
    fn tune_count(&self) -> usize {
        usize::from(self.volume.is_some())
            + usize::from(self.brightness.is_some())
            + self.mixer.len().min(content::MIXER_APPS)
    }

    /// Remember whether the outline is the tall pop-up: set when it grows
    /// into one, kept while it shrinks back, cleared when a card opens.
    fn note_tall_hud(&mut self, to: Presentation, t: f64) {
        if to.is_open() {
            self.tall_hud = false;
        } else if to == Presentation::Compact && self.hud_card(&self.live(t)).is_some() {
            self.tall_hud = true;
        }
    }

    /// The volume or brightness pop-up, when it shows as a tall card
    /// (`IslandPrefs::hud_style`): which, its level and mute.
    fn hud_card(&self, live: &[Live]) -> Option<(content::Tune, f32, bool)> {
        if self.prefs.hud_style != "card" {
            return None;
        }
        match live.first() {
            Some(Live::Hud(Hud::Volume { level, muted })) => Some((content::Tune::Volume, *level, *muted)),
            Some(Live::Hud(Hud::Brightness(level))) => Some((content::Tune::Brightness, *level, false)),
            _ => None,
        }
    }

    /// The tall pop-up's slider under (x, y): anywhere on the card works.
    fn hud_card_at(&self, x: f64, y: f64, t: f64) -> Option<content::Tune> {
        if self.island.presentation() != Presentation::Compact || !self.pill_rect(t).contains(x, y) {
            return None;
        }
        self.hud_card(&self.live(t)).map(|(tune, _, _)| tune)
    }

    /// The tall pop-up's slider dragged to y: the level follows at once
    /// (brightness is set when it's let go), and the card stays a moment longer.
    fn hud_drag_to(&mut self, tune: content::Tune, y: f64, t: f64) -> bool {
        let level = content::cc_slider_level(content::hud_card_slider(self.settled_pill()), y);
        let hud = match tune {
            content::Tune::Brightness => {
                let level = level.max(0.05);
                self.brightness = Some(level);
                self.brightness_set_at = t;
                Hud::Brightness(level)
            }
            _ => {
                self.volume = Some((level, false));
                self.volume_out = Some(level);
                self.volume_set_at = t;
                Hud::Volume { level, muted: false }
            }
        };
        self.activities.report(Report::Hud(hud), t);
        true
    }

    /// The Controls slider under (x, y), while that panel is open.
    fn tune_at(&self, x: f64, y: f64, t: f64) -> Option<content::Tune> {
        if !self.island.presentation().is_open() {
            return None;
        }
        let cr = self.content_rect(self.settled_pill());
        let sliders = match self.open_content(&self.live(t)) {
            OpenContent::Panel(Panel::Controls) => {
                content::tune_sliders(cr, self.volume.is_some(), self.brightness.is_some(), self.mixer.len())
            }
            // Control Centre's tall sliders (the Sliders style).
            OpenContent::Clock => content::cc_sliders(cr, self.clock_row()),
            _ => return None,
        };
        sliders.into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, tune)| tune)
    }

    /// A slider's level for the pointer at (x, y): along it, or up a tall one.
    fn tune_level(&self, tune: content::Tune, x: f64, y: f64) -> f32 {
        let cr = self.content_rect(self.settled_pill());
        match content::cc_sliders(cr, self.clock_row()).into_iter().find(|(_, t)| *t == tune) {
            Some((r, _)) if self.panel.is_none() => content::cc_slider_level(r, y),
            _ => content::tune_fraction(cr, x),
        }
    }

    /// A Controls slider dragged to x. Volume follows the pointer; the
    /// screen's brightness is set once, when the slider is let go.
    fn tune_to(&mut self, tune: content::Tune, x: f64, y: f64, t: f64) -> bool {
        let level = self.tune_level(tune, x, y);
        match tune {
            content::Tune::Volume => {
                self.volume = Some((level, false));
                self.volume_out = Some(level);
                self.volume_set_at = t;
            }
            content::Tune::Brightness => {
                // Never all the way to black: the screen must stay readable.
                self.brightness = Some(level.max(0.05));
                self.brightness_set_at = t;
            }
            content::Tune::App(i) => {
                if let Some(a) = self.mixer.get_mut(i) {
                    a.level = level;
                }
            }
        }
        true
    }

    /// The playing song's key (`Track::key`).
    fn song_key(&self) -> Option<String> {
        let m = self.activities.media()?;
        Some(format!("{}\u{1f}{}", m.artist.trim().to_lowercase(), m.title.trim().to_lowercase()))
    }

    /// Where the song is for its lyrics: the position, nudged by the timing set in the menu.
    fn lyrics_pos(&self, m: &MediaInfo, t: f64) -> f64 {
        let delay = self.song_key().and_then(|k| self.lyrics_delay.get(&k).copied()).unwrap_or(0.0);
        m.position_now(t).unwrap_or(0.0) - delay
    }

    /// A list panel's length and its footer (line, is a button).
    fn panel_list(&self, p: Panel) -> (usize, Option<(String, bool)>) {
        let c = self.activities.connectivity();
        match p {
            Panel::Wifi => (c.wifi.networks.len(), content::wifi_footer(c)),
            Panel::Bluetooth => (c.bt.devices.len(), content::bt_footer(c)),
            Panel::Shelf => (self.shelf.len(), content::shelf_footer(self.shelf.len(), self.dragging)),
            Panel::System | Panel::Stopwatch | Panel::Calendar | Panel::Controls => (0, None),
            Panel::Todo => (self.todo.items.len(), Some((content::TODO_ADD.to_string(), true))),
            Panel::Shortcuts => (self.prefs.shortcuts.len(), Some((content::SHORTCUTS_EDIT.to_string(), true))),
            Panel::Clipboard => {
                let n = self.clip.len();
                (n, (n > 0).then(|| (content::CLIPBOARD_CLEAR.to_string(), true)))
            }
            Panel::Rewind => (self.rewind.len(), None),
            Panel::Pickup => (self.pickup_rows().len(), None),
        }
    }

    /// How far the open list is scrolled (kept in range as it changes).
    fn scroll_of(&self, p: Panel) -> usize {
        let (total, footer) = self.panel_list(p);
        self.list_scroll.min(content::max_scroll(total, footer.is_some()))
    }

    /// Scrolling over an open list moves it a row at a time.
    fn scroll_list(&mut self, p: Panel, dy: f64) -> bool {
        self.list_acc += dy;
        if self.list_acc.abs() < 1.0 {
            return false;
        }
        let down = self.list_acc > 0.0;
        self.list_acc = 0.0;
        let (total, footer) = self.panel_list(p);
        let max = content::max_scroll(total, footer.is_some());
        let now = self.scroll_of(p);
        let next = if down { (now + 1).min(max) } else { now.saturating_sub(1) };
        self.list_scroll = next;
        next != now
    }

    fn conn_act(&mut self, hit: ConnHit, t: f64) -> bool {
        let c = self.activities.connectivity().clone();
        match hit {
            ConnHit::Open(p) => {
                self.panel = Some(p);
                self.list_scroll = 0;
                self.activities.report(Report::Connectivity(ConnUpdate::ClearFailure), t);
                match p {
                    Panel::Wifi => self.conn_commands.push(ConnCommand::ScanWifi),
                    Panel::Bluetooth => self.conn_commands.push(ConnCommand::ListBluetooth),
                    // The slider needs the screen's brightness: ask for it.
                    Panel::Controls => {
                        self.ui_actions.push(UiAction::ReadBrightness);
                        self.ui_actions.push(UiAction::ReadMixer);
                    }
                    // How worn the battery is: read once each time the panel opens.
                    Panel::System => self.ui_actions.push(UiAction::ReadBatteryHealth),
                    Panel::Shelf
                    | Panel::Clipboard
                    | Panel::Stopwatch
                    | Panel::Todo
                    | Panel::Calendar
                    | Panel::Shortcuts
                    | Panel::Rewind
                    | Panel::Pickup => {}
                }
            }
            ConnHit::Quick(q) => {
                use content::Quick;
                match q {
                    Quick::Step(dir) => {
                        let max = content::QUICK_MINUTES.len() - 1;
                        self.quick = if dir < 0 { self.quick.saturating_sub(1) } else { (self.quick + 1).min(max) };
                    }
                    Quick::Start => {
                        let secs = f64::from(content::QUICK_MINUTES[self.quick]) * 60.0;
                        // The island shows the new timer's card instead of Control Centre.
                        self.home = false;
                        return self.timer_command(TimerCommand::Start { secs, label: String::new() }, t);
                    }
                    Quick::Calendar => {
                        self.panel = Some(Panel::Calendar);
                        self.cal_view = None;
                    }
                    // The island gets out of the way (and out of the picture).
                    Quick::Screenshot => {
                        self.ui_actions.push(UiAction::Screenshot);
                        return self.signal(Signal::Escape, t);
                    }
                    Quick::Lock => {
                        self.ui_actions.push(UiAction::Lock);
                        return self.signal(Signal::Escape, t);
                    }
                }
            }
            ConnHit::DarkMode => self.ui_actions.push(UiAction::DarkMode),
            ConnHit::ClearNote => {
                if let Some(id) = self.phone_note() {
                    self.ui_actions.push(UiAction::Phone(islet_core::phone::ToPhone::Dismiss { id: id.clone() }));
                    self.activities.forget_phone_note(&id);
                    if self.activities.notes().next().is_none() {
                        return self.signal(Signal::Escape, t);
                    }
                }
            }
            // "Type…": a box for a reply of your own (the island never takes the keyboard).
            ConnHit::QuickReply(i) if i == self.quick_replies().len() => {
                let Some(id) = self.reply_target() else { return false };
                self.ui_actions.push(UiAction::Settings(format!("reply:{id}")));
                return self.signal(Signal::Escape, t);
            }
            ConnHit::QuickReply(i) => {
                let (Some(id), Some(words)) = (self.reply_target(), self.quick_replies().into_iter().nth(i)) else {
                    return false;
                };
                self.send_reply(id, words);
                return self.signal(Signal::Escape, t);
            }
            ConnHit::Month(dir) => {
                let (y, m) = self.cal_month();
                self.cal_view = Some(islet_core::calendar::shift_month(y, m, i32::from(dir)));
            }
            ConnHit::Remove(i) if self.panel == Some(Panel::Todo) => {
                if let Some(id) = self.todo.ordered().get(i).map(|item| item.id) {
                    self.todo.remove(id);
                    self.todo_dirty = true;
                }
            }
            ConnHit::Remove(i) => {
                if i < self.shelf.len() {
                    self.shelf.remove(i);
                    self.shelf_dirty = true;
                }
            }
            ConnHit::Back => {
                self.panel = None;
                self.list_scroll = 0;
            }
            ConnHit::Home => {
                self.home = true;
                self.panel = None;
                self.control = None;
                self.scrub = None;
                // Show the current network and device on the buttons.
                self.conn_commands.push(ConnCommand::Status);
            }
            ConnHit::Return => self.home = false,
            ConnHit::Menu(i) => return self.menu_act(i, t),
            ConnHit::LyricsShift(dir) => {
                if let Some(key) = self.song_key() {
                    let d = self.lyrics_delay.entry(key).or_insert(0.0);
                    *d = ((*d + f64::from(dir) * LYRICS_STEP) * 2.0).round() / 2.0;
                }
            }
            // The switch flips at once; the radio's real state follows (and
            // flips it back, with a message, if the OS says no).
            ConnHit::Power => match self.panel {
                Some(Panel::Wifi) => {
                    let on = !c.wifi.enabled;
                    self.conn_commands.push(ConnCommand::SetPower(Radio::Wifi, on));
                    let wifi = WifiState { enabled: on, ..c.wifi.clone() };
                    self.activities.report(Report::Connectivity(ConnUpdate::Wifi(wifi)), t);
                }
                Some(Panel::Bluetooth) => {
                    let on = !c.bt.powered;
                    self.conn_commands.push(ConnCommand::SetPower(Radio::Bluetooth, on));
                    let bt = BtState { powered: on, ..c.bt.clone() };
                    self.activities.report(Report::Connectivity(ConnUpdate::Bluetooth(bt)), t);
                }
                _ => {}
            },
            ConnHit::Row(i) => match self.panel {
                Some(Panel::Shortcuts) => {
                    if let Some(s) = self.prefs.shortcuts.get(i) {
                        // Open it and get out of the way.
                        self.ui_actions.push(UiAction::Shortcut(s.target.clone()));
                        return self.signal(Signal::Escape, t);
                    }
                }
                Some(Panel::Wifi) => {
                    if let Some(n) = c.wifi.networks.get(i).filter(|n| !n.active) {
                        self.conn_commands.push(ConnCommand::ConnectWifi { ssid: n.ssid.clone(), password: None });
                    }
                }
                Some(Panel::Bluetooth) => {
                    if let Some(d) = c.bt.devices.get(i) {
                        if !c.bt.can_connect {
                            self.ui_actions.push(UiAction::Url(BLUETOOTH_SETTINGS.into()));
                        } else if d.connected {
                            self.conn_commands.push(ConnCommand::DisconnectBluetooth(d.id.clone()));
                        } else {
                            self.conn_commands.push(ConnCommand::ConnectBluetooth(d.id.clone()));
                        }
                    }
                }
                Some(Panel::Shelf) => {
                    if let Some(item) = self.shelf.get(i) {
                        self.ui_actions.push(UiAction::Path(item.path.clone()));
                    }
                }
                Some(Panel::Clipboard) => {
                    if let Some(clip) = self.clip.get(i).cloned() {
                        self.clip.add(clip.clone());
                        self.clip_out.push(clip);
                    }
                }
                Some(Panel::Todo) => {
                    if let Some(id) = self.todo.ordered().get(i).map(|item| item.id) {
                        self.todo.toggle(id);
                        self.todo_dirty = true;
                    }
                }
                Some(Panel::Pickup) => self.pickup_act(i + self.scroll_of(Panel::Pickup), t),
                Some(Panel::Rewind) => {
                    if let Some(act) = self.rewind.get(i + self.scroll_of(Panel::Rewind)).map(|e| e.act.clone()) {
                        self.rewind_act(act, t);
                    }
                }
                Some(Panel::System | Panel::Stopwatch | Panel::Calendar | Panel::Controls) | None => {}
            },
            ConnHit::Footer => match (self.panel, &c.failure) {
                (Some(Panel::Wifi), Some((_, Some(ssid)))) => {
                    self.ui_actions.push(UiAction::Settings(format!("wifi:{ssid}")))
                }
                (Some(Panel::Bluetooth), _) => self.ui_actions.push(UiAction::Url(BLUETOOTH_SETTINGS.into())),
                (Some(Panel::Clipboard), _) => self.clip.clear(),
                (Some(Panel::Todo | Panel::Shortcuts), _) => self.ui_actions.push(UiAction::Settings("extras".into())),
                _ => {}
            },
        }
        self.sync_live(t);
        true
    }

    /// The island described for screen readers.
    pub fn accessibility(&self, t: f64) -> A11y {
        use islet_core::activity::Hud;
        let live = self.live(t);
        let pct = |v: f32| (v * 100.0).round() as i32;
        let label = match live.first() {
            None => match self.clock {
                Some(now) if self.island.presentation().is_open() || self.prefs.idle_clock => {
                    let (time, suffix) = islet_core::clock::format_time(&now, self.h24);
                    format!("Islet. {time}{}", suffix.map_or(String::new(), |s| format!(" {s}")))
                }
                _ => "Islet".to_string(),
            },
            Some(Live::Alarm(a)) => tf("Alarm ringing: {}", &[&a.title()]),
            Some(Live::Call(Call { phone: Some(pc), since, .. })) => {
                if pc.ringing {
                    tf("Call from {} on {}", &[&pc.name, &pc.phone])
                } else {
                    tf("On a call with {}, {}", &[&pc.name, &content::format_duration(t - since)])
                }
            }
            Some(Live::Call(c)) => {
                let mut s = if c.app.is_empty() {
                    tf("On a call, {}", &[&content::format_duration(t - c.since)])
                } else {
                    tf("On a call in {}, {}", &[&c.app, &content::format_duration(t - c.since)])
                };
                if c.muted == Some(true) {
                    s = format!("{s}, {}", tr("microphone muted"));
                }
                s
            }
            Some(Live::Hud(Hud::Volume { muted: true, .. })) => tr("Volume muted").to_string(),
            Some(Live::Hud(Hud::Volume { level, .. })) => tf("Volume {}%", &[&pct(*level)]),
            Some(Live::Hud(Hud::Brightness(b))) => tf("Brightness {}%", &[&pct(*b)]),
            Some(Live::Hud(Hud::CapsLock(on))) => tr(if *on { "Caps Lock on" } else { "Caps Lock off" }).to_string(),
            Some(Live::Hud(Hud::WifiJoined(name))) => tf("Connected to {}", &[name]),
            Some(Live::Hud(Hud::Airplane(on))) => {
                tr(if *on { "Airplane mode on" } else { "Airplane mode off" }).to_string()
            }
            Some(Live::Hud(Hud::DoNotDisturb(on))) => {
                tr(if *on { "Do Not Disturb on" } else { "Do Not Disturb off" }).to_string()
            }
            Some(Live::Hud(Hud::Hotspot(on))) => tr(if *on { "Hotspot on" } else { "Hotspot off" }).to_string(),
            Some(Live::Hud(Hud::PowerSaver(on))) => {
                tr(if *on { "Power saving on" } else { "Power saving off" }).to_string()
            }
            Some(Live::Note(n)) => tf("Notification from {}: {}", &[&n.app, &n.summary]),
            Some(Live::Battery {
                device: d,
                reason:
                    reason @ (islet_core::activity::PeekReason::ChargerChanged | islet_core::activity::PeekReason::Full),
            }) => format!("{}, {}%", content::charging_label(d, *reason), d.percent),
            Some(Live::Battery { device: d, .. }) => {
                if d.charging {
                    tf("{} {}%, charging", &[&d.name, &d.percent])
                } else {
                    format!("{} {}%", d.name, d.percent)
                }
            }
            Some(Live::Custom(c)) => match c.progress {
                Some(p) => format!("{}, {}%", c.title, (p * 100.0).round() as i32),
                None => tf("{}, in progress", &[&c.title]),
            },
            Some(Live::Stopwatch(sw)) => {
                let s = tf("Stopwatch, {}", &[&islet_core::stopwatch::format(sw.elapsed(t), false)]);
                if sw.running() {
                    s
                } else {
                    format!("{s}, {}", tr("paused"))
                }
            }
            Some(Live::Timer(tm)) => {
                let s = tf("{}, {} left", &[&tm.title(), &islet_core::timer::format_countdown(tm.remaining(t))]);
                if tm.running() {
                    s
                } else {
                    format!("{s}, {}", tr("paused"))
                }
            }
            Some(Live::Event { event, starts_at }) => {
                format!("{} {}", event.summary, islet_core::calendar::relative(starts_at.ceil() as i64, t as i64))
            }
            Some(Live::Navigation(n)) => match (&n.phone, &n.route) {
                (Some(d), _) => tf("Directions on {}: {}", &[&d.phone, &format!("{} {}", d.next, d.detail).trim()]),
                (None, Some(r)) => {
                    tf("Navigation to {}: {}", &[&n.trip.title(), &islet_core::nav::format_minutes(r.duration)])
                }
                (None, None) => tf("Navigation to {}", &[&n.trip.title()]),
            },
            Some(Live::Media(m)) => {
                let mut s = format!("{}: {}", tr(if m.playing { "Now playing" } else { "Paused" }), m.title);
                if !m.artist.is_empty() {
                    s = tf("{} by {}", &[&s, &m.artist]);
                }
                if !m.app_name.is_empty() {
                    s = tf("{}, in {}", &[&s, &m.app_name]);
                }
                s
            }
        };
        // What the small icons on the empty island say.
        let label = match self.mode_icons().as_slice() {
            [] => label,
            icons if live.is_empty() => {
                let names: Vec<&str> = icons
                    .iter()
                    .map(|i| {
                        tr(match i {
                            Icon::Airplane => "Airplane mode on",
                            Icon::Hotspot => "Hotspot on",
                            Icon::Leaf => "Power saving on",
                            _ => "Do Not Disturb on",
                        })
                    })
                    .collect();
                format!("{label}. {}", names.join(", "))
            }
            _ => label,
        };
        let label = match self.privacy_shown().then(|| self.activities.privacy().describe()).flatten() {
            Some(p) => format!("{label}. {p}"),
            None => label,
        };
        let open = self.island.presentation().is_open();
        let mut buttons = Vec::new();
        if open && !self.animating(t) {
            let outer = self.content_rect(self.pill_rect(t));
            let cr = self.card_rect(t);
            let c = self.activities.connectivity();
            let shown = self.open_content(&live);
            if Self::has_header(&shown) {
                buttons.push((tr("Control Centre").to_string(), content::home_button(outer)));
            }
            if self.home && matches!(shown, OpenContent::Clock) {
                buttons.push((tf("Back to {}", &[&self.activity_label(&live)]), content::return_button(outer)));
            }
            match shown {
                OpenContent::Call(c) => {
                    let name = tr(if c.muted == Some(true) { "Unmute microphone" } else { "Mute microphone" });
                    buttons.push((name.into(), content::call_mute_button(cr)));
                }
                OpenContent::Menu => {
                    let items = self.menu_items(t);
                    for (item, r) in items.iter().zip(content::menu_rows(cr, items.len())) {
                        if item.action == content::MenuAction::LyricsTiming {
                            let (minus, plus) = content::menu_stepper(r);
                            buttons.push((tr("Lyrics sooner").into(), minus));
                            buttons.push((tr("Lyrics later").into(), plus));
                            continue;
                        }
                        let state = match item.switch {
                            Some(on) => format!(", {}", tr(if on { "on" } else { "off" })),
                            None => String::new(),
                        };
                        buttons.push((format!("{}{state}", item.label), r));
                    }
                }
                OpenContent::Media(m) => {
                    for (r, ctl) in content::media_controls(cr, self.volume.is_some()) {
                        let name = match ctl {
                            Control::Previous => tr("Previous"),
                            Control::PlayPause if m.playing => tr("Pause"),
                            Control::PlayPause => tr("Play"),
                            Control::Next => tr("Next"),
                            Control::Scrub | Control::Volume => continue,
                        };
                        buttons.push((name.to_string(), r));
                    }
                }
                OpenContent::Alarm(a) => {
                    let [(snooze, _), (stop, _)] = content::alarm_controls(cr);
                    buttons.push((tr(if a.id == TIMER_ALARM_ID { "Repeat" } else { "Snooze" }).into(), snooze));
                    buttons.push((tr("Stop").into(), stop));
                }
                OpenContent::Custom(c) if c.id == content::HOG_ID => {
                    for (r, b) in content::hog_buttons(cr) {
                        let name = match b {
                            content::HogButton::Ignore => tr("Ignore").to_string(),
                            content::HogButton::Close => tf("Close {}", &[&c.title]),
                        };
                        buttons.push((name, r));
                    }
                }
                OpenContent::Notes if self.reply_target().is_some() => {
                    let replies = self.reply_chips();
                    let chips = content::quick_reply_chips(cr, &replies, true, self.activities.notes().count());
                    for (r, words) in chips.into_iter().zip(&replies) {
                        buttons.push((tf("Reply “{}”", &[words]), r));
                    }
                }
                OpenContent::Agenda => {
                    for (i, e) in self.agenda_events().enumerate() {
                        if self.join_link(e).is_some() {
                            buttons.push((tf("Join {}", &[&e.summary]), content::agenda_join_button(cr, i)));
                        }
                    }
                }
                OpenContent::Timer(tm) => {
                    let [(pause, _), (stop, _)] = content::timer_controls(cr);
                    buttons.push((tr(if tm.running() { "Pause" } else { "Resume" }).into(), pause));
                    buttons.push((tr("Stop timer").into(), stop));
                }
                OpenContent::Nav(_) => {
                    for (r, ctl) in content::nav_controls(cr) {
                        let name = match ctl {
                            NavControl::GoogleMaps => tr("Open in Google Maps"),
                            NavControl::Waze => tr("Open in Waze"),
                            NavControl::Stop => tr("Stop navigation"),
                        };
                        buttons.push((name.into(), r));
                    }
                }
                OpenContent::Clock => {
                    for (r, p) in content::clock_chips(cr, self.clock_row()) {
                        let name = match p {
                            Panel::Wifi => {
                                let state = match c.wifi_network() {
                                    _ if !c.wifi_on() => format!(", {}", tr("off")),
                                    Some(n) => format!(", {n}"),
                                    None => format!(", {}", tr("on")),
                                };
                                format!("{}{state}", tr("Wi-Fi"))
                            }
                            Panel::Bluetooth => {
                                let state = match c.connected_device() {
                                    _ if !c.bt_on() => format!(", {}", tr("off")),
                                    Some(d) => format!(", {}", d.name),
                                    None => format!(", {}", tr("on")),
                                };
                                format!("{}{state}", tr("Bluetooth"))
                            }
                            Panel::Shelf => tf("Shelf, {} items", &[&self.shelf.len()]),
                            Panel::System => tr("System monitor").into(),
                            Panel::Controls => tr("Volume and brightness").into(),
                            Panel::Stopwatch => tr("Stopwatch").into(),
                            Panel::Todo => tf("To-do, {} left", &[&self.todo.left()]),
                            Panel::Calendar => tr("Calendar").into(),
                            Panel::Shortcuts => tr("Shortcuts").into(),
                            Panel::Clipboard => tf("Clipboard history, {} items", &[&self.clip.len()]),
                            Panel::Rewind => tr("Rewind").into(),
                            Panel::Pickup => tr("Pick up from your phone").into(),
                        };
                        buttons.push((name, r));
                    }
                    let minutes = content::QUICK_MINUTES[self.quick];
                    for (r, q) in content::quick_row(cr, self.clock_row()) {
                        let name = match q {
                            content::Quick::Step(d) if d < 0 => tr("Shorter timer").to_string(),
                            content::Quick::Step(_) => tr("Longer timer").to_string(),
                            content::Quick::Start => tf("Start a {}-minute timer", &[&minutes]),
                            content::Quick::Calendar => tr("Calendar").to_string(),
                            content::Quick::Screenshot => tr("Take a screenshot").to_string(),
                            content::Quick::Lock => tr("Lock the computer").to_string(),
                        };
                        buttons.push((name, r));
                    }
                }
                OpenContent::Panel(p) => {
                    buttons.push((tr("Back").into(), content::list_header(cr)));
                    if p == Panel::Controls {
                        let sliders = content::tune_sliders(
                            cr,
                            self.volume.is_some(),
                            self.brightness.is_some(),
                            self.mixer.len(),
                        );
                        for (r, tune) in sliders {
                            let (name, level) = match tune {
                                content::Tune::Volume => (tr("Volume").to_string(), self.volume.map_or(0.0, |v| v.0)),
                                content::Tune::Brightness => {
                                    (tr("Brightness").to_string(), self.brightness.unwrap_or(0.0))
                                }
                                content::Tune::App(i) => {
                                    let a = &self.mixer[i];
                                    (tf("{} volume", &[&a.name]), a.level)
                                }
                            };
                            buttons.push((format!("{name}, {}%", (level * 100.0).round() as i32), r));
                        }
                        let dark = content::dark_mode_button(cr, self.tune_count());
                        buttons.push((tr("Switch dark / light mode").into(), dark));
                    }
                    if p == Panel::Calendar {
                        for (r, dir) in content::calendar_arrows(cr) {
                            buttons.push((tr(if dir < 0 { "Previous month" } else { "Next month" }).into(), r));
                        }
                    }
                    let radio = match p {
                        Panel::Wifi if c.wifi.available => Some((tr("Wi-Fi"), c.wifi.enabled)),
                        Panel::Bluetooth if c.bt.available => Some((tr("Bluetooth"), c.bt.powered)),
                        _ => None,
                    };
                    if let Some((name, on)) = radio {
                        let words = if on { tf("Turn {} off", &[&name]) } else { tf("Turn {} on", &[&name]) };
                        buttons.push((words, content::power_switch(cr)));
                    }
                    let names: Vec<String> = match p {
                        Panel::Wifi => c
                            .wifi
                            .networks
                            .iter()
                            .map(|n| {
                                format!(
                                    "{}{}",
                                    n.ssid,
                                    if n.active {
                                        format!(", {}", tr("connected"))
                                    } else if n.secure && !n.known {
                                        format!(", {}", tr("needs a password"))
                                    } else {
                                        String::new()
                                    }
                                )
                            })
                            .collect(),
                        Panel::Bluetooth => c
                            .bt
                            .devices
                            .iter()
                            .map(|d| {
                                format!("{}, {}", d.name, tr(if d.connected { "connected" } else { "not connected" }))
                            })
                            .collect(),
                        Panel::Shelf => self.shelf.iter().map(|i| tf("Open {}", &[&i.name()])).collect(),
                        Panel::System | Panel::Stopwatch | Panel::Calendar | Panel::Controls => Vec::new(),
                        Panel::Shortcuts => self.prefs.shortcuts.iter().map(|s| tf("Open {}", &[&s.name])).collect(),
                        Panel::Todo => self
                            .todo
                            .ordered()
                            .iter()
                            .map(|i| format!("{}, {}", i.text, tr(if i.done { "done" } else { "to do" })))
                            .collect(),
                        Panel::Clipboard => self.clip.items().map(|c| tf("Copy {}", &[&c.label()])).collect(),
                        Panel::Rewind => self.rewind.entries().map(|e| format!("{}, {}", e.title, e.detail)).collect(),
                        Panel::Pickup => {
                            self.pickup_rows().into_iter().map(|(_, t, d, _)| format!("{t}, {d}")).collect()
                        }
                    };
                    let (total, footer) = self.panel_list(p);
                    let scroll = self.scroll_of(p);
                    let rows = content::list_rows(cr, content::shown_rows(total, scroll, footer.is_some()));
                    for (name, r) in names.into_iter().skip(scroll).zip(rows) {
                        buttons.push((name, r));
                    }
                }
                _ => {}
            }
        }
        A11y { label, expanded: open, bounds: self.bounds(t), buttons }
    }

    /// A screen reader pressed the island (None) or one of its buttons.
    pub fn a11y_press(&mut self, button: Option<usize>, t: f64) -> bool {
        let Some(i) = button else { return self.signal(Signal::Click, t) };
        let Some((_, r)) = self.accessibility(t).buttons.get(i).cloned() else { return false };
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        self.handle(Event::PointerDown { x, y, button: Button::Primary }, t);
        self.handle(Event::PointerUp { x, y, button: Button::Primary }, t)
    }

    /// Where media commands go: the shown session's source.
    pub fn media_source(&self) -> String {
        self.activities.media().map(|m| m.source.clone()).unwrap_or_default()
    }

    /// Commands for the media session, collected since the last call.
    pub fn take_commands(&mut self) -> Vec<MediaCommand> {
        std::mem::take(&mut self.commands)
    }

    /// The wall clock (Unix seconds) and UTC offset, for calendar events.
    /// Returns true when "up next" changed.
    pub fn set_wall(&mut self, epoch: f64, utc_offset: i64, t: f64) -> bool {
        let moved = utc_offset != self.utc_offset;
        self.wall = epoch;
        self.utc_offset = utc_offset;
        // A new day (or time zone): lay the lessons out again.
        if !self.timetable.lessons.is_empty() && (moved || self.today() != self.lessons_day) {
            self.refresh_soon();
        }
        self.update_up_next(t)
    }

    fn update_up_next(&mut self, t: f64) -> bool {
        let now = self.wall as i64;
        let next =
            islet_core::calendar::up_next(&self.soon, now).map(|e| (e.clone(), t + (e.start as f64 - self.wall)));
        self.report(Report::UpNext(next), t)
    }

    /// The events on the agenda card: what is on now and the next day's.
    fn agenda_events(&self) -> impl Iterator<Item = &islet_core::calendar::CalEvent> {
        let now = self.wall as i64;
        self.soon.iter().filter(move |e| e.end > now && e.start < now + 24 * 3600).take(content::AGENDA_ROWS)
    }

    /// An event's video-call link, once it is about to start or is on.
    fn join_link(&self, e: &islet_core::calendar::CalEvent) -> Option<String> {
        let now = self.wall as i64;
        let soon = !e.all_day && e.start - now <= islet_core::calendar::SOON_SECS && e.end > now;
        e.link.clone().filter(|_| soon)
    }

    /// The next few events for the agenda card.
    fn agenda(&self) -> Vec<content::AgendaRow> {
        let now = self.wall as i64;
        self.agenda_events()
            .map(|e| {
                let local = (e.start + self.utc_offset).rem_euclid(86_400);
                let time = if e.all_day {
                    tr("All day").to_string()
                } else {
                    islet_core::alarm::format_hm((local / 3600) as u8, (local / 60 % 60) as u8, self.h24)
                };
                content::AgendaRow {
                    time,
                    title: e.summary.clone(),
                    location: e.location.clone(),
                    now: !e.all_day && e.start <= now,
                    join: self.join_link(e).is_some(),
                }
            })
            .collect()
    }

    /// The call link of the Join button at (x, y) on the agenda card.
    fn join_at(&self, x: f64, y: f64, t: f64) -> Option<String> {
        if !self.island.presentation().is_open() || !matches!(self.open_content(&self.live(t)), OpenContent::Agenda) {
            return None;
        }
        let card = self.card_rect(t);
        self.agenda_events()
            .enumerate()
            .find(|(i, _)| content::agenda_join_button(card, *i).contains(x, y))
            .and_then(|(_, e)| self.join_link(e))
    }

    /// Move the island down from the top edge (the window grows to match).
    pub fn set_top(&mut self, top: f64) {
        self.top = top;
    }

    /// A low-end computer (see `limits::is_low_end`): Performance "auto"
    /// keeps the light limits on it.
    pub fn set_low_end(&mut self, low: bool) {
        self.low_end = low;
        self.apply_limits();
    }

    /// How much is kept and how smoothly things move (Settings → Extras →
    /// Performance): full, light, or Power saver's light limits with the
    /// island held still.
    pub fn limits(&self) -> Limits {
        Limits::pick(&self.prefs.performance, self.low_end)
    }

    fn apply_limits(&mut self) {
        let l = self.limits();
        self.clip.set_limits(l.clipboard_items, l.clipboard_chars);
        self.activities.set_note_history(l.notes);
        crate::providers::art::set_size(l.art_px);
        content::set_still(l.ambient_fps == 0);
    }

    /// The pause between frames while something moves on its own; None
    /// when Power saver holds it still.
    fn ambient_frame(&self) -> Option<Duration> {
        self.limits().ambient_frame_micros().map(Duration::from_micros)
    }

    pub fn set_prefs(&mut self, prefs: IslandPrefs) {
        content::set_accent(prefs.accent_rgb());
        self.prefs = prefs;
        self.h24 = self.prefs.h24(self.locale_h24);
        if !self.locale.is_empty() {
            self.apply_language();
        }
        self.apply_limits();
        if !self.prefs.lyrics {
            self.lyrics = None;
        }
        if !self.prefs.clipboard {
            // Turning history off forgets it.
            self.clip.clear();
            if self.panel == Some(Panel::Clipboard) {
                self.panel = None;
            }
        }
    }

    /// The song whose lyrics to look up: the one playing, while lyrics are on.
    pub fn lyrics_wanted(&self) -> Option<islet_core::lyrics::Track> {
        if !self.prefs.lyrics {
            return None;
        }
        let m = self.activities.media().filter(|m| !m.title.trim().is_empty())?;
        Some(islet_core::lyrics::Track {
            title: m.title.clone(),
            artist: m.artist.clone(),
            album: m.album.clone(),
            duration: m.duration.filter(|d| d.is_finite() && *d > 0.0).map(|d| d.round() as u32),
            file: m.file.clone(),
        })
    }

    /// Synced lyrics for the song on the island, when lyrics are on and
    /// the song has them.
    fn song_lyrics(&self) -> Option<&islet_core::lyrics::Lyrics> {
        if !self.prefs.lyrics {
            return None;
        }
        let key = self.song_key()?;
        match &self.lyrics {
            Some((k, Some(l))) if *k == key && !l.is_empty() => Some(l),
            _ => None,
        }
    }

    /// Lyrics run through the compact pill (not beside a notch: it would
    /// hide the middle of every line).
    fn lyrics_in_bar(&self, live: &[Live]) -> bool {
        self.notch.is_none() && matches!(live.first(), Some(Live::Media(_))) && self.song_lyrics().is_some()
    }

    /// The name on Control Centre's button back to the activity.
    fn activity_label(&self, live: &[Live]) -> String {
        match self.open_content_as(live, false) {
            OpenContent::Media(_) => tr("Now Playing").into(),
            OpenContent::Timer(tm) => tm.title().to_string(),
            OpenContent::Nav(_) => tr("Navigation").into(),
            OpenContent::Notes => tr("Notifications").into(),
            OpenContent::Agenda => tr("Calendar").into(),
            OpenContent::Battery => tr("Battery").into(),
            OpenContent::Custom(c) => c.title.clone(),
            OpenContent::Call(_) => tr("Call").into(),
            _ => tr("Back").into(),
        }
    }

    /// Whether the empty island is hidden until hovered: Settings' switch,
    /// and nothing live, hovered, dragged over or in use (camera dot).
    fn shown_target(&self) -> f64 {
        let hide = self.prefs.auto_hide
            && self.notch.is_none()
            && self.island.presentation() == Presentation::Idle
            && !self.hovered
            && !self.dragging
            && !self.privacy_shown();
        if hide || self.hidden_for_fullscreen() || self.hidden_for_now() {
            0.0
        } else {
            1.0
        }
    }

    /// Over a fullscreen video or game the whole island steps aside, music
    /// and all, until the pointer comes to the top of the screen. It still
    /// shows when it's opened, when files are dragged to it, and for a
    /// ringing alarm or timer.
    fn hidden_for_fullscreen(&self) -> bool {
        (self.fullscreen || self.front_app_hides())
            && !self.hovered
            && !self.dragging
            && !self.island.presentation().is_open()
            && self.activities.alarm().is_none()
            && !self.timer_ringing
    }

    /// The app in front is one the user asked the island to step aside for.
    fn front_app_hides(&self) -> bool {
        !self.front_app.is_empty() && islet_core::clipboard::excluded(&self.front_app, &self.prefs.hide_with)
    }

    /// "Hide for an hour" from the menu: like fullscreen, it still shows
    /// while pointed at, while open, and for alarms. (The deadline is
    /// checked by `tick`.)
    fn hidden_for_now(&self) -> bool {
        self.hidden_until.is_some()
            && !self.hovered
            && !self.dragging
            && !self.island.presentation().is_open()
            && self.activities.alarm().is_none()
            && !self.timer_ringing
    }

    fn update_shown(&mut self, t: f64) -> bool {
        let v = self.shown_target();
        if (self.shown.target() - v).abs() < 1e-9 {
            return false;
        }
        if self.reduce_motion {
            self.shown.snap(v);
        } else {
            self.shown.set_target(v, t, SHOW_SPRING);
        }
        true
    }

    /// History entries the user chose to copy again.
    pub fn take_clipboard_copies(&mut self) -> Vec<islet_core::clipboard::Clip> {
        std::mem::take(&mut self.clip_out)
    }

    pub fn prefs(&self) -> &IslandPrefs {
        &self.prefs
    }

    /// Apply a provider report. Returns true if a redraw is needed.
    pub fn report(&mut self, r: Report, t: f64) -> bool {
        self.remember(&r, t);
        match r {
            // A photo from the phone: on the shelf, ready to drag out.
            Report::PhonePhoto { path, .. } => self.drop_files(vec![(path, false)], t),
            Report::PhoneRemote(action) => self.remote(&action, t),
            Report::Away(away) => self.away(away, t),
            Report::PhoneHandoff(h) => {
                self.phone_handoff = (!h.is_empty()).then_some((h, t));
                false
            }
            r => self.report_inner(r, t),
        }
    }

    fn report_inner(&mut self, r: Report, t: f64) -> bool {
        // Shared from the phone: onto the clipboard, and a note saying so.
        if let Report::Shared(_, text) = &r {
            self.ui_actions.push(UiAction::CopyText(text.clone()));
        }
        // Hidden apps' sessions don't reach the island.
        let r = match r {
            Report::Media(Some(m)) if self.prefs.excludes(&m.app_name, &m.source) => Report::Media(None),
            r => r,
        };
        if let Report::Volume(level, muted) = r {
            self.volume = Some((level, muted));
            return self.island.presentation().is_open();
        }
        if let Report::Hud(Hud::Volume { level, muted }) = &r {
            self.volume = Some((*level, *muted));
            // The slider's own change: no pop-up over the card.
            if t - self.volume_set_at < 1.0 {
                return self.island.presentation().is_open();
            }
        }
        if let Report::Hog(hog) = r {
            return self.set_hog(hog, t);
        }
        if let Report::BatteryHealth(h) = r {
            self.battery_health = h;
            self.sync_live(t);
            return self.island.presentation().is_open();
        }
        if let Report::Modes { airplane, dnd, hotspot, saver } = r {
            // The first reading is how things are; only changes pop up.
            let mut changed = false;
            for (now, was, hud) in [
                (airplane, &mut self.airplane, Hud::Airplane as fn(bool) -> Hud),
                (dnd, &mut self.dnd, Hud::DoNotDisturb as fn(bool) -> Hud),
                (hotspot, &mut self.hotspot, Hud::Hotspot as fn(bool) -> Hud),
                (saver, &mut self.saver, Hud::PowerSaver as fn(bool) -> Hud),
            ] {
                let Some(now) = now else { continue };
                let before = was.replace(now);
                if before == Some(now) {
                    continue;
                }
                changed = true;
                if before.is_some() && self.prefs.mode_indicators {
                    self.activities.report(Report::Hud(hud(now)), t);
                }
            }
            return self.sync_live(t) || changed;
        }
        if let Report::Mixer(apps) = r {
            // Not while one of its sliders is held: the rows could move.
            if !matches!(self.tune, Some(content::Tune::App(_))) {
                self.mixer = apps.unwrap_or_default();
                self.mixer.truncate(content::MIXER_APPS);
                self.sync_live(t);
            }
            return self.island.presentation().is_open();
        }
        if let Report::Brightness(level) = r {
            self.brightness = Some(level);
            // The Controls panel grows a second slider.
            self.sync_live(t);
            return self.island.presentation().is_open();
        }
        if let Report::Hud(Hud::Brightness(level)) = &r {
            // The slider's own change: keep its value, and no pop-up.
            if t - self.brightness_set_at < 2.0 {
                return self.island.presentation().is_open();
            }
            self.brightness = Some(*level);
        }
        if let Report::Lyrics(key, l) = r {
            self.lyrics = Some((key, l));
            self.sync_live(t);
            return true;
        }
        if let Report::Clipboard(clip, app) = &r {
            use islet_core::clipboard::{excluded, Clip};
            let from_excluded = app.as_deref().is_some_and(|a| excluded(a, &self.prefs.clipboard_exclude));
            let changed = self.prefs.clipboard
                && !from_excluded
                && match clip {
                    Clip::Text(text) => self.clip.push(text),
                    Clip::Image(image) => self.clip.push_image(image.clone()),
                };
            return changed && self.panel == Some(Panel::Clipboard) && self.island.presentation().is_open();
        }
        // Wi-Fi joined a network (not just a refreshed list): say so.
        if let Report::Connectivity(ConnUpdate::Wifi(w)) = &r {
            let before = self.activities.connectivity().wifi.current.clone();
            let known = self.wifi_seen;
            self.wifi_seen = true;
            if let Some(now) = w.current.clone().filter(|now| known && before.as_ref() != Some(now)) {
                let changed = self.activities.report(r, t);
                return self.report(Report::Hud(Hud::WifiJoined(now)), t) || changed;
            }
        }
        if let Report::Calendar(_) = &r {
            let changed = self.activities.report(r, t);
            self.refresh_soon();
            return self.update_up_next(t) || self.sync_live(t) || changed;
        }
        if let Report::Hud(h) = &r {
            let on = match h {
                Hud::Volume { .. } => self.prefs.volume_hud,
                Hud::Brightness(_) => self.prefs.brightness_hud,
                Hud::CapsLock(_) => self.prefs.caps_lock_hud,
                Hud::WifiJoined(_) => self.prefs.wifi_popup,
                Hud::Airplane(_) | Hud::DoNotDisturb(_) | Hud::Hotspot(_) | Hud::PowerSaver(_) => {
                    self.prefs.mode_indicators
                }
            };
            if !on {
                return false;
            }
        }
        if let Report::PhoneCall(_) = &r {
            return self.phone_call_changed(r, t);
        }
        let changed = self.activities.report(r, t);
        self.sync_live(t) || changed
    }

    /// Store the current wall-clock time. Returns true when the displayed
    /// minute changed while the clock is on screen (a redraw is needed).
    pub fn set_time(&mut self, now: LocalTime, t: f64) -> bool {
        let ticked = self.clock.is_some_and(|c| c.second != now.second) && self.seconds_ticking(t);
        let changed = ticked || self.clock.is_none_or(|c| (c.hour, c.minute, c.day) != (now.hour, now.minute, now.day));
        self.clock = Some(now);
        let alarm = changed && self.alarm_events(&now, t);
        (changed && self.clock_shown(t)) || alarm
    }

    fn live(&self, t: f64) -> Vec<Live> {
        let mut v = self.activities.live(t);
        if !self.prefs.calls {
            // (The phone's calls still show: this is about the microphone.)
            v.retain(|l| !matches!(l, Live::Call(c) if c.phone.is_none()));
        }
        // Pop-ups paused from the menu, or held while a focus round runs:
        // brief notices wait, lasting things stay.
        if self.quiet_until.is_some_and(|q| t < q) || self.focusing() {
            v.retain(|l| !matches!(l, Live::Hud(_) | Live::Battery { .. } | Live::Note(_) | Live::Event { .. }));
        }
        if v.len() > 1 {
            let n = self.rotation % v.len();
            v.rotate_left(n);
        }
        v
    }

    /// Scroll or two-finger swipe over the island: step to the next live
    /// activity once enough has accumulated (one step per gesture).
    /// Is the pointer on Control Centre's timer button (the new styles,
    /// where scrolling over it changes its length)?
    fn over_timer_start(&self, t: f64) -> bool {
        let row = self.clock_row();
        if row.style == content::CcStyle::Classic
            || !self.island.presentation().is_open()
            || !matches!(self.open_content(&self.live(t)), OpenContent::Clock)
        {
            return false;
        }
        let (x, y) = self.pointer;
        content::quick_row(self.content_rect(self.settled_pill()), row)
            .iter()
            .any(|(r, q)| *q == content::Quick::Start && r.contains(x, y))
    }

    /// A minute step per notch: down for shorter, up for longer.
    fn scroll_timer(&mut self, dy: f64) -> bool {
        self.scroll_acc += dy;
        if self.scroll_acc.abs() < 1.0 {
            return false;
        }
        let longer = self.scroll_acc < 0.0;
        self.scroll_acc = 0.0;
        let max = content::QUICK_MINUTES.len() - 1;
        let before = self.quick;
        self.quick = if longer { (self.quick + 1).min(max) } else { self.quick.saturating_sub(1) };
        self.quick != before
    }

    /// The line beside the date: where the school day stands, or else the next alarm.
    fn clock_note<'a>(class: &'a Option<String>, alarm: &'a Option<String>) -> Option<content::ClockNote<'a>> {
        match (class, alarm) {
            (Some(c), _) => Some(content::ClockNote {
                icon: islet_render::elements::Icon::Calendar,
                color: content::GREEN,
                text: c,
            }),
            (None, Some(a)) => Some(content::ClockNote {
                icon: islet_render::elements::Icon::Bell(0),
                color: content::ORANGE,
                text: a,
            }),
            (None, None) => None,
        }
    }

    /// The photo behind Control Centre (None: no photo).
    pub fn set_cc_photo(&mut self, photo: Option<islet_core::activity::ArtImage>) {
        self.cc_photo = photo;
    }

    fn scroll(&mut self, dx: f64, dy: f64, t: f64) -> bool {
        // Scrolling back (up) over the empty island opens Rewind.
        if self.activities.live(t).is_empty() && !self.island.presentation().is_open() && !self.rewind.is_empty() {
            self.scroll_acc += dy;
            if self.scroll_acc <= -1.0 {
                self.scroll_acc = 0.0;
                return self.open_rewind(t);
            }
            return false;
        }
        if self.activities.live(t).len() < 2 {
            return false;
        }
        self.scroll_acc += if dy.abs() >= dx.abs() { dy } else { dx };
        if self.scroll_acc.abs() < 1.0 || t - self.last_switch < SWITCH_COOLDOWN {
            return false;
        }
        self.scroll_acc = 0.0;
        self.last_switch = t;
        self.rotation = self.rotation.wrapping_add(1);
        let start = self.bounds(t);
        let p = self.island.presentation();
        self.set_targets(self.target_dims(p, t), spring_for(p, p), t);
        self.anim_region = start.union(&self.target_bounds());
        true
    }

    fn open_content(&self, live: &[Live]) -> OpenContent<'_> {
        self.open_content_as(live, self.home)
    }

    /// What the island opens on; `home`: Control Centre unless an alarm rings.
    fn open_content_as(&self, live: &[Live], home: bool) -> OpenContent<'_> {
        // A HUD is only a moment's notice: the card shows what is under it.
        let live = match live.first() {
            Some(Live::Hud(_)) => &live[1..],
            _ => live,
        };
        if let (Some(Live::Alarm(_)), Some(a)) = (live.first(), self.activities.alarm()) {
            OpenContent::Alarm(a)
        } else if self.menu {
            OpenContent::Menu
        } else if self.panel == Some(Panel::Stopwatch) {
            OpenContent::Stopwatch(self.activities.stopwatch())
        } else if let Some(p) = self.panel {
            OpenContent::Panel(p)
        } else if home {
            OpenContent::Clock
        } else if self.notes_open || matches!(live.first(), Some(Live::Note(_))) {
            OpenContent::Notes
        } else if let Some(Live::Event { .. }) = live.first() {
            OpenContent::Agenda
        } else if let (Some(Live::Custom(_)), Some(c)) = (live.first(), self.activities.custom().first()) {
            OpenContent::Custom(c)
        } else if let Some(Live::Call(c)) = live.first() {
            OpenContent::Call(c.clone())
        } else if let (Some(Live::Timer(_)), Some(tm)) = (live.first(), self.activities.timer()) {
            OpenContent::Timer(tm)
        } else if let (Some(Live::Stopwatch(_)), Some(sw)) = (live.first(), self.activities.stopwatch()) {
            OpenContent::Stopwatch(Some(sw))
        } else if matches!(live.first(), Some(Live::Battery { .. })) {
            OpenContent::Battery
        } else if let (Some(Live::Navigation(_)) | None, Some(n)) = (live.first(), self.activities.nav()) {
            OpenContent::Nav(n)
        } else if let Some(m) = self.activities.media() {
            OpenContent::Media(m)
        } else {
            OpenContent::Clock
        }
    }

    /// What the clock card shows besides the time.
    fn clock_row(&self) -> ClockRow {
        ClockRow {
            shelf: !self.shelf.is_empty(),
            clipboard: self.prefs.clipboard,
            todo: !self.prefs.hides("todo"),
            stopwatch: !self.prefs.hides("stopwatch"),
            todo_left: self.todo.left(),
            shortcuts: !self.prefs.shortcuts.is_empty(),
            world: self.prefs.world_clocks.iter().any(|c| islet_core::worldclock::find(c).is_some()),
            no_timer: self.prefs.hides("timer"),
            no_calendar: self.prefs.hides("calendar"),
            no_screenshot: self.prefs.hides("screenshot"),
            no_lock: self.prefs.hides("lock"),
            no_system: self.prefs.hides("system"),
            no_controls: self.prefs.hides("controls"),
            style: content::CcStyle::parse(&self.prefs.cc_style),
            order: content::CcOrder::from_ids(&self.prefs.cc_order),
            home: self.home,
            volume: self.volume.is_some(),
            brightness: self.brightness.is_some(),
        }
    }

    /// The chosen world clocks: name, local time, days ahead.
    fn world_clocks(&self) -> Vec<(String, islet_core::clock::LocalTime, i32)> {
        let here = (self.utc_offset / 60) as i32;
        self.prefs
            .world_clocks
            .iter()
            .take(islet_core::worldclock::MAX)
            .filter_map(|c| {
                let (name, _, _) = islet_core::worldclock::find(c)?;
                let (now, days) = islet_core::worldclock::city_time(name, self.wall as i64, here)?;
                // The city's name in the language in use.
                Some((tr(name).to_string(), now, days))
            })
            .collect()
    }

    /// The month on the calendar card.
    fn cal_month(&self) -> (i32, u8) {
        self.cal_view.or(self.clock.map(|now| (now.year, now.month))).unwrap_or((1970, 1))
    }

    /// The next alarm for the clock card: "7:30 · in 8 h 15 min".
    fn next_alarm_label(&self) -> Option<String> {
        let now = self.clock?;
        let (a, mins) = self.alarms.upcoming(&now)?;
        Some(format!("{} · {}", islet_core::alarm::format_hm(a.hour, a.minute, self.h24), content::until_label(mins)))
    }

    /// The next few events for the calendar card: (when, what).
    fn upcoming_events(&self) -> Vec<content::Upcoming> {
        use islet_core::calendar::{countdown, is_deadline, CalEvent};
        const ROWS: usize = 4;
        let now = self.wall as i64;
        let today = (now + self.utc_offset).div_euclid(86_400);
        let ahead = || self.activities.calendar().iter().filter(move |e| e.end > now);
        // Deadlines come first, however far off: up to two, so there is
        // still room for what is on today. The rest follow in order.
        let deadlines: Vec<&CalEvent> = ahead().filter(|e| is_deadline(&e.summary)).take(2).collect();
        let others = ahead().filter(|e| !deadlines.iter().any(|d| std::ptr::eq(*d, *e)));
        let row = |e: &CalEvent, deadline: bool| {
            if deadline {
                let when = tf("Due {}", &[&countdown(e, now, self.utc_offset)]);
                return content::Upcoming { when, name: e.summary.clone(), deadline };
            }
            let local = e.start + if e.all_day { 0 } else { self.utc_offset };
            let day = local.div_euclid(86_400);
            let (_, month, d) = islet_core::calendar::civil_from_days(day);
            let date = match day - today {
                i64::MIN..=0 => tr("Today").to_string(),
                1 => tr("Tomorrow").to_string(),
                _ => tf("{} {}‖day and short month", &[&d, &islet_core::clock::month_short(month)]),
            };
            let when = if e.all_day {
                date
            } else {
                let secs = local.rem_euclid(86_400);
                let hm = islet_core::alarm::format_hm((secs / 3600) as u8, (secs / 60 % 60) as u8, self.h24);
                format!("{date} · {hm}")
            };
            content::Upcoming { when, name: e.summary.clone(), deadline }
        };
        let mut rows: Vec<content::Upcoming> = deadlines.iter().map(|e| row(e, true)).collect();
        rows.extend(others.take(ROWS - rows.len()).map(|e| row(e, false)));
        rows
    }

    fn stopwatch_card_open(&self, t: f64) -> bool {
        self.island.presentation().is_open() && matches!(self.open_content(&self.live(t)), OpenContent::Stopwatch(_))
    }

    fn clock_shown(&self, t: f64) -> bool {
        let card = (self.expanded_opacity(t) > 0.0 || self.island.presentation().is_open())
            && matches!(self.open_content(&self.live(t)), OpenContent::Clock);
        card || self.idle_clock_opacity(t, &self.live(t)) > 0.0 || self.strip_opacity(t) > 0.0
    }

    /// The time on the empty pill: on unless switched off, while nothing is
    /// live, fading as the pill grows into a card (and with the pill when it
    /// hides until hovered). Not on a notched Mac, where the notch hides it.
    /// 1 when the idle clock is on and nothing is live, whatever the pill's
    /// shape: with the status strip the time doesn't fade as the pill widens.
    fn idle_clock_base(&self, live: &[Live]) -> f32 {
        if !self.prefs.idle_clock || self.notch.is_some() || self.clock.is_none() || !live.is_empty() {
            0.0
        } else {
            1.0
        }
    }

    fn idle_clock_opacity(&self, t: f64, live: &[Live]) -> f32 {
        if !self.prefs.idle_clock || self.notch.is_some() || self.clock.is_none() || !live.is_empty() {
            return 0.0;
        }
        let p = self.pill_rect(t);
        // Fades as the pill widens into something else (not for the room
        // the airplane-mode / Do Not Disturb icons take).
        let shape = smooth((60.0 - p.h) / 16.0) * smooth((190.0 + self.mode_room() - p.w) / 40.0);
        let o = shape as f32;
        if o < 0.01 || self.shown.value(t) < 0.01 {
            0.0
        } else {
            o
        }
    }

    /// Expanded content fades and rises in as the pill grows taller, and out
    /// as it shrinks, so it never spills outside a closing island.
    pub fn expanded_opacity(&self, t: f64) -> f32 {
        if self.tall_hud {
            return 0.0;
        }
        // Fade in early in the card's growth (never below CONTENT_FROM_H, so nothing
        // shows in a compact-sized pill: 62 px); `unfold` shows each row only once
        // the outline has passed it.
        let full = self.open_h.max(CONTENT_MIN_FULL_H);
        let span = CONTENT_FADE_H.min(full - CONTENT_FROM_H);
        smooth((self.h.value(t) - CONTENT_FROM_H) / span) as f32
    }

    /// The card while the island opens or closes: laid out at its open size,
    /// a little smaller while the outline is narrower (in a few steps, so
    /// the text is drawn at only a few sizes), each row showing once the
    /// outline has passed it, so nothing is cut off at the edge.
    fn unfold(&self, els: &mut [Element], now: Rect, engine: &mut TextEngine) {
        let k = (now.w / self.open_w.max(1.0)).clamp(0.8, 1.0);
        let k = ((k * 50.0).round() / 50.0) as f32;
        let from_bottom = self.placement.from_bottom();
        let (ox, oy) = ((now.x + now.w / 2.0) as f32, if from_bottom { now.bottom() } else { now.y } as f32);
        let edge = if from_bottom { now.y } else { now.bottom() } as f32;
        for e in els.iter_mut() {
            // Backgrounds (the photo, its shade, the dock's wash) fill the card as it is.
            if let Element::Photo { .. } | Element::Tile { w: 300.0.., .. } = e {
                continue;
            }
            let el = if k < 1.0 { e.clone().scaled(ox, oy, k) } else { e.clone() };
            let past = islet_render::elements::bounds(&el, engine).map_or(1.0, |(x, y, w, h)| {
                let room = if from_bottom { y - edge } else { edge - (y + h) };
                // …and the sides, while the outline is still narrower.
                let side = (x - now.x as f32).min(now.right() as f32 - (x + w));
                (smooth(f64::from((room + 14.0) / 22.0)) * smooth(f64::from((side + 8.0) / 16.0))) as f32
            });
            *e = el.faded(past);
        }
    }

    /// Compact content shows while the pill is wide and short.
    fn compact_opacity(&self, t: f64, live: &[Live]) -> f32 {
        let p = self.pill_rect(t);
        // The tall pop-up's content comes in as the card grows.
        if self.tall_hud && self.hud_card(live).is_some() {
            return smooth((p.h - 80.0) / 100.0) as f32;
        }
        let full_w = match self.island.presentation() {
            Presentation::Minimal => target_size(Presentation::Minimal, None).0,
            _ => live.first().map_or(content::COMPACT_MEDIA_W, content::compact_width),
        };
        let span = (full_w.min(190.0) - IDLE_W - 6.0).max(1.0);
        (smooth((p.w - IDLE_W - 6.0) / span) * smooth((60.0 - p.h) / 20.0)) as f32
    }

    /// Whether anything is drawn inside the island right now (cheap check, so
    /// fonts are only loaded once there is something to show).
    pub fn has_content(&self, t: f64) -> bool {
        let live = self.live(t);
        self.expanded_opacity(t) > 0.0
            || self.compact_opacity(t, &live) > 0.0
            || self.privacy_opacity(t) > 0.0
            || self.idle_clock_opacity(t, &live) > 0.0
            || self.strip_opacity(t) > 0.0
            || (!self.mode_icons().is_empty() && live.is_empty() && self.pill_rect(t).h < 60.0)
    }

    /// The camera / microphone dot shows while the pill is closed (idle or
    /// compact) and fades as it opens; the two-at-once layout has no room.
    fn privacy_opacity(&self, t: f64) -> f32 {
        if !self.privacy_shown() || self.island.presentation() == Presentation::Minimal {
            return 0.0;
        }
        smooth((56.0 - self.pill_rect(t).h) / 12.0) as f32
    }

    /// The camera / microphone dot is on (in use, and not switched off).
    /// A call filling the pill already shows the microphone, in orange.
    fn privacy_shown(&self) -> bool {
        let call_in_pill =
            self.prefs.calls && self.activities.privacy().camera.is_none() && self.activities.call().is_some();
        self.prefs.privacy_dots && self.activities.privacy().active() && !call_in_pill
    }

    /// Green for the camera (it takes precedence), orange for the microphone.
    fn privacy_dot(&self, p: Rect, o: f32) -> Element {
        let color = if self.activities.privacy().camera.is_some() { content::GREEN } else { content::ORANGE };
        let d = PRIVACY_DOT;
        let (cx, cy) = (p.right() as f32 - PRIVACY_INSET, (p.y + p.h / 2.0) as f32);
        Element::Bar { x: cx - d / 2.0, y: cy - d / 2.0, w: d, h: d, color, opacity: o }
    }

    /// Everything drawn inside the island this frame.
    pub fn elements(&self, t: f64, engine: &mut TextEngine) -> Vec<Element> {
        let live = self.live(t);
        let p = self.pill_rect(t);
        let mut out = Vec::new();
        let eo = self.expanded_opacity(t);
        let first = out.len();
        // While the outline moves, the card is laid out at its open size.
        let moving = (p.w - self.open_w).abs() > 0.5 || (p.h - self.open_h).abs() > 0.5;
        let now = p;
        if eo > 0.0 {
            let p = if moving { self.pill_at(self.open_w, self.open_h) } else { p };
            let cr = self.content_rect(p);
            let open = self.open_content(&live);
            // Activity cards: "‹ Control Centre" on top, the card below it.
            let card = if Self::has_header(&open) {
                out.extend(content::home_button_elements(cr, eo, engine));
                content::below_header(cr)
            } else {
                cr
            };
            match open {
                OpenContent::Menu => out.extend(content::expanded_menu(cr, &self.menu_items(t), eo, engine)),
                OpenContent::Call(c) => out.extend(content::expanded_call(card, &c, t, eo, engine)),
                OpenContent::Alarm(a) => out.extend(content::expanded_alarm(cr, a, self.h24, t, eo, engine)),
                OpenContent::Timer(tm) => {
                    let streak = self.streak_label();
                    out.extend(content::expanded_timer(card, tm, streak.as_deref(), t, eo, engine));
                }
                OpenContent::Stopwatch(sw) => out.extend(content::expanded_stopwatch(card, sw, t, eo, engine)),
                OpenContent::Agenda => out.extend(content::expanded_agenda(card, &self.agenda(), eo, engine)),
                OpenContent::Custom(c) if c.id == content::HOG_ID => {
                    out.extend(content::expanded_hog(card, c, eo, engine))
                }
                OpenContent::Custom(c) => out.extend(content::expanded_custom(card, c, t, eo, engine)),
                OpenContent::Notes => {
                    let replies = if self.reply_target().is_some() { self.reply_chips() } else { Vec::new() };
                    let clear = self.phone_note().is_some();
                    out.extend(content::expanded_notes(card, self.activities.notes(), &replies, clear, eo, engine))
                }
                OpenContent::Panel(Panel::Wifi) => out.extend(content::expanded_wifi(
                    cr,
                    self.activities.connectivity(),
                    self.scroll_of(Panel::Wifi),
                    eo,
                    engine,
                )),
                OpenContent::Panel(Panel::Bluetooth) => out.extend(content::expanded_bluetooth(
                    cr,
                    self.activities.connectivity(),
                    self.scroll_of(Panel::Bluetooth),
                    eo,
                    engine,
                )),
                OpenContent::Panel(Panel::Pickup) => {
                    let rows: Vec<_> = self
                        .pickup_rows()
                        .into_iter()
                        .map(|(i, t, d, a)| {
                            let hint = match a {
                                PickUp::Timer(..) => tr("Start here"),
                                PickUp::Copy(_) => tr("Copy"),
                                PickUp::Open(_) => tr("Open"),
                            };
                            (i, t, d, hint.to_string())
                        })
                        .collect();
                    out.extend(content::expanded_pickup(cr, &rows, eo, engine))
                }
                OpenContent::Panel(Panel::Rewind) => {
                    let entries: Vec<_> =
                        self.rewind.entries().map(|e| (e, islet_core::rewind::ago(t - e.at))).collect();
                    out.extend(content::expanded_rewind(cr, &entries, self.scroll_of(Panel::Rewind), eo, engine))
                }
                OpenContent::Panel(Panel::Clipboard) => out.extend(content::expanded_clipboard(
                    cr,
                    &self.clip,
                    self.scroll_of(Panel::Clipboard),
                    eo,
                    engine,
                )),
                OpenContent::Panel(Panel::System) => {
                    out.extend(content::expanded_system(cr, self.activities.system(), self.battery_health, eo, engine))
                }
                OpenContent::Panel(Panel::Controls) => {
                    out.extend(content::expanded_controls(cr, self.volume, self.brightness, &self.mixer, eo, engine))
                }
                // Shown as OpenContent::Stopwatch instead.
                OpenContent::Panel(Panel::Stopwatch) => {}
                OpenContent::Panel(Panel::Calendar) => {
                    let (year, month) = self.cal_month();
                    let days =
                        islet_core::calendar::event_days(self.activities.calendar(), year, month, self.utc_offset);
                    let today = self.clock.unwrap_or(islet_core::clock::LocalTime {
                        year: 1970,
                        month: 1,
                        day: 1,
                        weekday: 4,
                        hour: 0,
                        minute: 0,
                        second: 0,
                    });
                    out.extend(content::expanded_calendar(
                        cr,
                        (year, month),
                        &today,
                        &days,
                        &self.upcoming_events(),
                        eo,
                        engine,
                    ));
                }
                OpenContent::Panel(Panel::Shortcuts) => out.extend(content::expanded_shortcuts(
                    cr,
                    &self.prefs.shortcuts,
                    self.scroll_of(Panel::Shortcuts),
                    eo,
                    engine,
                )),
                OpenContent::Panel(Panel::Todo) => {
                    out.extend(content::expanded_todo(cr, &self.todo, self.scroll_of(Panel::Todo), eo, engine))
                }
                OpenContent::Panel(Panel::Shelf) => out.extend(content::expanded_shelf(
                    cr,
                    &self.shelf,
                    self.dragging,
                    self.scroll_of(Panel::Shelf),
                    eo,
                    engine,
                )),
                OpenContent::Media(m) => {
                    let visual = self.prefs.visualizer;
                    out.extend(content::expanded_media(card, m, t, eo, self.scrub, self.volume, visual, engine));
                    if let Some(l) = self.song_lyrics() {
                        let pos = self.lyrics_pos(m, t);
                        out.extend(content::card_lyrics(card, l, pos, eo, engine));
                    }
                }
                OpenContent::Nav(n) => out.extend(content::expanded_nav(card, n, self.clock.as_ref(), eo, engine)),
                OpenContent::Battery => out.extend(content::expanded_battery(
                    card,
                    &self.activities.devices(),
                    self.activities.laptop(),
                    eo,
                    engine,
                )),
                OpenContent::Clock => {
                    let row = self.clock_row();
                    let photo = self.cc_photo.as_ref().filter(|_| self.prefs.cc_photo);
                    if let Some(img) = photo {
                        // The photo, darkened so the buttons stay readable.
                        let (x, y, w, h) = (p.x as f32, p.y as f32, p.w as f32, p.h as f32);
                        let radius = 40.0;
                        out.push(Element::Photo { x, y, w, h, radius, image: img.clone(), opacity: eo });
                        out.push(Element::Tile {
                            x,
                            y,
                            w,
                            h,
                            radius,
                            color: [0; 3],
                            color2: [0; 3],
                            opacity: eo * 0.42,
                        });
                    }
                    if row.style != content::CcStyle::Classic {
                        let (class, alarm) = (self.class_line(), self.next_alarm_label());
                        let note = Self::clock_note(&class, &alarm);
                        let world = self.world_clocks();
                        let view = content::CcView {
                            now: self.clock.as_ref(),
                            h24: self.h24,
                            note,
                            weather: self.activities.weather(),
                            fahrenheit: self.prefs.fahrenheit,
                            conn: self.activities.connectivity(),
                            shelf: self.shelf.len(),
                            todo_left: self.todo.left(),
                            minutes: content::QUICK_MINUTES[self.quick],
                            volume: self.volume,
                            brightness: self.brightness,
                            world: &world,
                            photo: photo.is_some(),
                        };
                        out.extend(content::cc_elements(cr, row, &view, eo, engine));
                    } else if let Some(now) = self.clock {
                        // Where the school day stands, or else the next alarm.
                        let (class, alarm) = (self.class_line(), self.next_alarm_label());
                        let note = Self::clock_note(&class, &alarm);
                        let weather = self.activities.weather().is_some();
                        out.extend(content::expanded_clock(cr, &now, self.h24, note, weather, eo, engine));
                    }
                    if row.style == content::CcStyle::Classic {
                        let minutes = content::QUICK_MINUTES[self.quick];
                        out.extend(content::quick_row_elements(cr, row, minutes, eo, engine));
                        let world = self.world_clocks();
                        if !world.is_empty() {
                            out.extend(content::world_clocks(cr, &world, self.h24, eo, engine));
                        }
                        out.extend(content::clock_chip_elements(
                            cr,
                            self.activities.connectivity(),
                            self.shelf.len(),
                            row,
                            eo,
                            engine,
                        ));
                        if let Some(w) = self.activities.weather() {
                            out.extend(content::clock_weather(cr, w, self.prefs.fahrenheit, eo));
                        }
                    }
                    out.extend(content::cc_notes_button_elements(cr, self.rewind.len(), eo));
                    if self.home {
                        let label = self.activity_label(&live);
                        out.extend(content::return_button_elements(cr, &label, eo, engine));
                    }
                }
            }
            if moving {
                self.unfold(&mut out[first..], now, engine);
            }
        }
        let co = self.compact_opacity(t, &live);
        if co > 0.0 {
            // While opening or closing, keep the layout of the closed state.
            let shape = match self.island.presentation() {
                p if p.is_open() => self.closed,
                p => p,
            };
            match (shape, live.first()) {
                (Presentation::Minimal, Some(first)) => {
                    // The lasting activity (music) keeps the pill; a transient
                    // battery peek is the one that buds off and merges back.
                    let (pill, bubble) = match (first, live.get(1)) {
                        (Live::Battery { .. }, Some(second)) if self.rotation == 0 => (second, Some(first)),
                        _ => (first, live.get(1)),
                    };
                    out.extend(content::minimal(p, self.bubble_circle(t), pill, bubble, t, co, self.h24));
                }
                (Presentation::Compact, Some(_)) if self.hud_card(&live).is_some() => {
                    if let Some((tune, level, muted)) = self.hud_card(&live) {
                        out.extend(content::hud_card(p, tune, level, muted, co));
                    }
                }
                (_, Some(first)) => {
                    // Leave the right end to the camera / microphone dot.
                    let room = if self.privacy_shown() { PRIVACY_W } else { 0.0 };
                    let inner = Rect::new(p.x, p.y, (p.w - room).max(1.0), p.h);
                    match (first, self.song_lyrics()) {
                        (Live::Media(m), Some(l)) if self.lyrics_in_bar(&live) => {
                            out.extend(content::compact_lyrics(inner, m, l, self.lyrics_pos(m, t), t, co, engine))
                        }
                        _ => out.extend(content::compact(inner, first, t, co, engine)),
                    }
                }
                _ => {}
            }
        }
        // The time stays put while the hovered pill grows a status strip
        // around it (which shows the time even with the idle clock off).
        let so = self.strip_opacity(t);
        let io =
            if so > 0.0 { 1.0f32.min(so.max(self.idle_clock_base(&live))) } else { self.idle_clock_opacity(t, &live) };
        if let (true, Some(now)) = (io > 0.0, self.clock) {
            // Centred in what the camera / microphone dot leaves free.
            let room = if self.privacy_shown() { PRIVACY_W } else { 0.0 };
            let mut inner = Rect::new(p.x, p.y, (p.w - room).max(1.0), p.h);
            if so > 0.0 {
                // With more on one side, the time glides over as the strip
                // grows in, so the row as a whole stays centred.
                let items = self.status_items();
                inner.x += content::status_shift(items.len()) * f64::from(so);
                out.extend(content::status_strip(inner, &items, so));
            }
            let mo = self.mode_opacity(&live, p, so);
            let icons = self.mode_icons();
            out.extend(content::idle_clock(inner, &now, self.h24, self.clock_face(), io, &icons, mo, engine));
        }
        // Airplane mode / Do Not Disturb with the time off: the icons alone,
        // centred (with the time, they lead its row).
        let icons = self.mode_icons();
        let mo = self.mode_opacity(&live, p, so);
        if !icons.is_empty() && mo > 0.0 && !(io > 0.0 && self.clock.is_some()) {
            let w = content::mode_icons_width(icons.len()) - 6.0;
            let x = (p.x + p.w / 2.0) as f32 - w / 2.0;
            out.extend(content::mode_icons(&icons, x, (p.y + p.h / 2.0) as f32, mo));
        }
        let po = self.privacy_opacity(t);
        if po > 0.0 {
            out.push(self.privacy_dot(p, po));
        }
        // The island fading out (hover-only, fullscreen): its content too.
        let shown = self.shown.value(t).clamp(0.0, 1.0) as f32;
        if shown < 0.01 {
            return Vec::new();
        }
        if shown < 0.999 {
            out = out.into_iter().map(|e| e.faded(shown)).collect();
        }
        out
    }

    /// Size for a presentation, adapted to what it shows.
    fn target_dims(&self, p: Presentation, t: f64) -> (f64, f64, f64) {
        let (w, h, r) = target_size(p, None);
        let live = self.live(t);
        let dims = match p {
            // Hovered and empty: room for the status strip, if it has anything.
            Presentation::Peek if self.strip_allowed() && live.is_empty() => {
                let room = if self.privacy_shown() { PRIVACY_W } else { 0.0 };
                let strip = content::status_width(self.status_items().len());
                (w.max(strip + room), h, r)
            }
            // Room on the left for the airplane-mode / Do Not Disturb icons.
            Presentation::Idle | Presentation::Peek if live.is_empty() && !self.mode_icons().is_empty() => {
                (w + self.mode_room(), h, r)
            }
            Presentation::Compact if self.hud_card(&live).is_some() => {
                (content::HUD_CARD_W, content::HUD_CARD_H, content::HUD_CARD_R)
            }
            Presentation::Compact => {
                let room = if self.privacy_shown() { PRIVACY_W } else { 0.0 };
                let cw = if self.lyrics_in_bar(&live) {
                    content::COMPACT_LYRICS_W
                } else {
                    live.first().map_or(w, content::compact_width)
                };
                (cw + room, h, r)
            }
            Presentation::Expanded => {
                let open = self.open_content(&live);
                let header = if Self::has_header(&open) { content::CARD_HEADER_H } else { 0.0 };
                let h = header
                    + match open {
                        OpenContent::Menu => content::menu_height(self.menu_items(t).len()),
                        OpenContent::Call(_) => content::CALL_H,
                        OpenContent::Alarm(_) => content::ALARM_H,
                        OpenContent::Timer(_) => content::TIMER_H,
                        OpenContent::Stopwatch(_) => content::STOPWATCH_H,
                        OpenContent::Agenda => content::agenda_height(self.agenda().len()),
                        OpenContent::Custom(_) => content::CUSTOM_H,
                        OpenContent::Notes => {
                            let replies = if self.reply_target().is_some() { self.reply_chips() } else { Vec::new() };
                            content::notes_height(self.activities.notes().count(), &replies)
                        }
                        OpenContent::Panel(p) => {
                            let c = self.activities.connectivity();
                            match p {
                                Panel::Wifi => {
                                    content::list_height(c.wifi.networks.len(), content::wifi_footer(c).is_some())
                                }
                                Panel::Bluetooth => {
                                    content::list_height(c.bt.devices.len(), content::bt_footer(c).is_some())
                                }
                                Panel::System => content::system_height(
                                    content::system_lines(self.activities.system(), self.battery_health).len(),
                                ),
                                Panel::Controls => content::controls_height(self.tune_count()),
                                Panel::Stopwatch => content::STOPWATCH_H,
                                Panel::Todo => content::list_height(self.todo.items.len(), true),
                                Panel::Calendar => content::CALENDAR_H,
                                Panel::Shortcuts => content::list_height(self.prefs.shortcuts.len(), true),
                                Panel::Clipboard => content::list_height(self.clip.len(), !self.clip.is_empty()),
                                Panel::Rewind => content::list_height(self.rewind.len(), false),
                                Panel::Pickup => content::list_height(self.pickup_rows().len(), false),
                                Panel::Shelf => content::list_height(
                                    self.shelf.len(),
                                    content::shelf_footer(self.shelf.len(), self.dragging).is_some(),
                                ),
                            }
                        }
                        OpenContent::Media(_) if self.song_lyrics().is_some() => MEDIA_H + content::CARD_LYRICS_H,
                        OpenContent::Media(_) | OpenContent::Nav(_) => MEDIA_H,
                        // Classic is shorter when every quick button is switched off.
                        OpenContent::Clock => content::cc_height(self.clock_row()),
                        OpenContent::Battery => {
                            let rows =
                                self.activities.devices().len() + usize::from(self.activities.laptop().is_some());
                            content::battery_list_height(rows)
                        }
                    };
                (w, h, r)
            }
            _ => (w, h, r),
        };
        match self.notch {
            None => dims,
            Some((nw, nh)) => notch_dims(p, dims, nw, nh),
        }
    }

    fn set_targets(&mut self, (w, h, r): (f64, f64, f64), spring: Spring, t: f64) {
        let spring = Motion::parse(&self.prefs.motion).tune(spring);
        // Opening, the width leads and the height follows (the pill stretches,
        // then drops into a card); closing, the height goes first.
        let opening = h > self.h.target() + 0.5;
        let closing = h < self.h.target() - 0.5;
        let quick = Spring::new(spring.response * 0.82, spring.damping);
        let slow = Spring::new(spring.response * 1.08, spring.damping);
        let (ws, hs) = match (opening, closing) {
            (true, _) => (quick, slow),
            (_, true) => (slow, quick),
            _ => (spring, spring),
        };
        for (a, v, spring) in [(&mut self.w, w, ws), (&mut self.h, h, hs), (&mut self.r, r, hs)] {
            if self.reduce_motion {
                a.snap(v);
            } else if (a.target() - v).abs() > 1e-9 {
                a.set_target(v, t, spring);
            }
        }
    }

    /// The spring for a notification coming onto the small island (a small
    /// bounce) or leaving it (a gentle pull), or None if neither is happening.
    fn note_spring(&mut self, to: Presentation, t: f64) -> Option<Spring> {
        let up = to == Presentation::Compact && matches!(self.live(t).first(), Some(Live::Note(_)));
        let was = std::mem::replace(&mut self.note_up, up);
        match (was, up) {
            (false, true) => Some(NOTE_POP),
            (true, false) if !to.is_open() => Some(NOTE_CLOSE),
            _ => None,
        }
    }

    /// Feed a signal to the state machine and retarget the springs.
    fn signal(&mut self, s: Signal, t: f64) -> bool {
        let from = self.island.presentation();
        let Some(to) = self.island.apply(s) else { return false };
        self.strip_linger = from == Presentation::Peek && to == Presentation::Idle;
        let spring = self.note_spring(to, t).unwrap_or_else(|| spring_for(from, to));
        let start = self.bounds(t);
        let dims = self.target_dims(to, t);
        self.set_targets(dims, spring, t);
        self.note_tall_hud(to, t);
        if to.is_open() {
            (self.open_w, self.open_h, _) = dims;
        } else {
            self.closed = to;
        }
        // The bubble buds off with the bouncy split spring but is absorbed
        // quickly, before the pill has grown much (as on iOS).
        let (bubble, bubble_spring) =
            if to == Presentation::Minimal { (BUBBLE_OFFSET, spring) } else { (0.0, BUBBLE_MERGE) };
        if self.reduce_motion {
            self.bubble.snap(bubble);
        } else if self.bubble.target() != bubble {
            self.bubble.set_target(bubble, t, Motion::parse(&self.prefs.motion).tune(bubble_spring));
        }
        self.anim_region = start.union(&self.target_bounds());
        if !to.is_open() {
            self.left_open_at = None;
            self.control = None;
            self.scrub = None;
            self.panel = None;
            self.list_scroll = 0;
            self.home = false;
            self.menu = false;
            self.notes_open = false;
        } else if !from.is_open() && matches!(self.open_content(&self.live(t)), OpenContent::Notes) {
            self.notes_open = true;
        } else if !from.is_open() && matches!(self.open_content(&self.live(t)), OpenContent::Clock) {
            // Show the current network and device on the clock card's buttons.
            self.conn_commands.push(ConnCommand::Status);
        }
        self.update_shown(t);
        true
    }

    /// Bring the presentation and size in line with what is live.
    fn sync_live(&mut self, t: f64) -> bool {
        let live = self.live(t);
        // The tall volume / brightness card shows on its own for its moment.
        let n = if self.hud_card(&live).is_some() { 1 } else { live.len() };
        if n != self.live_count {
            self.live_count = n;
            self.rotation = 0; // a new set of activities starts from the top
        }
        let mut changed = self.signal(Signal::LiveActivities(n), t);
        // Same presentation, new content size (a battery peek handing over to
        // media): glide to the new size.
        let p = self.island.presentation();
        let dims = self.target_dims(p, t);
        let note = self.note_spring(p, t);
        if (self.w.target() - dims.0).abs() > 0.5 || (self.h.target() - dims.1).abs() > 0.5 {
            let start = self.bounds(t);
            self.set_targets(dims, note.unwrap_or_else(|| spring_for(p, p)), t);
            self.note_tall_hud(p, t);
            if p.is_open() {
                (self.open_w, self.open_h, _) = dims;
            }
            self.anim_region = start.union(&self.target_bounds());
            changed = true;
        }
        changed
    }

    fn pointer_at(&mut self, x: f64, y: f64, t: f64) -> bool {
        let inside = self.hit(x, y, t);
        if inside == self.hovered {
            return false;
        }
        self.hovered = inside;
        let changed = if inside {
            self.left_open_at = None;
            if self.island.presentation() == Presentation::Idle {
                // Wait a moment: the pointer may only be passing by.
                self.hover_since = Some(t);
                false
            } else {
                self.signal(Signal::PointerEnter, t)
            }
        } else {
            self.hover_since = None;
            if self.island.presentation().is_open() {
                self.left_open_at = Some(t);
            }
            self.press = None;
            self.signal(Signal::PointerLeave, t)
        };
        // A hidden island (fullscreen video) shows while the pointer is on it.
        self.update_shown(t) || changed
    }

    /// The media control under (x, y) on an open "Now Playing" card.
    fn control_at(&self, x: f64, y: f64, t: f64) -> Option<Control> {
        if !self.island.presentation().is_open() {
            return None;
        }
        if !matches!(self.open_content(&self.live(t)), OpenContent::Media(_)) {
            return None;
        }
        let cr = self.card_rect(t);
        content::media_controls(cr, self.volume.is_some()).into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, c)| c)
    }

    /// Returns true when the event changed what is on screen.
    pub fn handle(&mut self, e: Event, t: f64) -> bool {
        match e {
            Event::PointerMove { y, .. } if self.hud_drag.is_some() => {
                let tune = self.hud_drag.unwrap_or(content::Tune::Volume);
                self.hud_drag_to(tune, y, t)
            }
            Event::PointerMove { x, .. } if self.control == Some(Control::Volume) => self.volume_from(x, t),
            Event::PointerMove { x, y } if self.tune.is_some() => {
                let tune = self.tune.unwrap_or(content::Tune::Volume);
                self.tune_to(tune, x, y, t)
            }
            Event::PointerMove { x, .. } if self.control == Some(Control::Scrub) => {
                self.scrub = Some(content::scrub_fraction(self.card_rect(t), x));
                true
            }
            Event::PointerMove { x, y } if self.drags_shelf_row(x, y) => true,
            Event::PointerMove { x, y } => {
                self.pointer = (x, y);
                self.pointer_at(x, y, t)
            }
            Event::PointerLeave => self.pointer_at(f64::NAN, f64::NAN, t),
            Event::PointerDown { x, y, button: Button::Primary } if self.hit(x, y, t) => {
                if let Some(tune) = self.hud_card_at(x, y, t) {
                    self.hud_drag = Some(tune);
                    return self.hud_drag_to(tune, y, t);
                }
                if let Some(c) = self.timer_control_at(x, y, t) {
                    self.timer_control = Some(c);
                    return true;
                }
                if let Some(c) = self.stopwatch_control_at(x, y, t) {
                    self.stopwatch_control = Some(c);
                    return true;
                }
                if self.call_mute_at(x, y, t) {
                    self.call_press = true;
                    return true;
                }
                if let Some(b) = self.call_button_at(x, y, t) {
                    self.call_button = Some(b);
                    return true;
                }
                if let Some(link) = self.join_at(x, y, t) {
                    self.join_press = Some(link);
                    return true;
                }
                if let Some(tune) = self.tune_at(x, y, t) {
                    self.tune = Some(tune);
                    return self.tune_to(tune, x, y, t);
                }
                if let Some(b) = self.hog_button_at(x, y, t) {
                    self.hog_press = Some(b);
                    return true;
                }
                if let Some(h) = self.conn_hit_at(x, y, t) {
                    self.conn_hit = Some(h);
                    self.press_at = (x, y);
                    return true;
                }
                if let Some(c) = self.alarm_control_at(x, y, t) {
                    self.alarm_control = Some(c);
                    return true;
                }
                if let Some(c) = self.nav_control_at(x, y, t) {
                    self.nav_control = Some(c);
                    return true;
                }
                match self.control_at(x, y, t) {
                    Some(c) => {
                        self.control = Some(c);
                        if c == Control::Volume {
                            self.volume_from(x, t);
                        }
                        if c == Control::Scrub && self.activities.media().is_some_and(|m| m.caps.seek) {
                            self.scrub = Some(content::scrub_fraction(self.card_rect(t), x));
                        }
                        true
                    }
                    None => {
                        self.press = Some(Press { at: t, long_fired: false });
                        false
                    }
                }
            }
            Event::PointerUp { x, y, button: Button::Primary } => {
                if let Some(tune) = self.hud_drag.take() {
                    self.hud_drag_to(tune, y, t);
                    if tune == content::Tune::Brightness {
                        self.brightness_out = self.brightness;
                    }
                    return true;
                }
                if let Some(b) = self.call_button.take() {
                    if self.call_button_at(x, y, t) == Some(b) {
                        self.ui_actions
                            .push(UiAction::Phone(islet_core::phone::ToPhone::Call { r#do: b.wire().into() }));
                    }
                    return true;
                }
                if std::mem::take(&mut self.call_press) {
                    if self.call_mute_at(x, y, t) {
                        return self.toggle_mic(t);
                    }
                    return true;
                }
                if let Some(link) = self.join_press.take() {
                    // Released on the same button: open the call, and get out of its way.
                    if self.join_at(x, y, t).as_ref() == Some(&link) {
                        self.ui_actions.push(UiAction::Url(link));
                        return self.signal(Signal::Escape, t);
                    }
                    return true;
                }
                if let Some(c) = self.stopwatch_control.take() {
                    if self.stopwatch_control_at(x, y, t) != Some(c) {
                        return true;
                    }
                    let (exists, running) = match &self.stopwatch {
                        Some(sw) => (true, sw.running()),
                        None => (false, false),
                    };
                    let cmd = match c {
                        StopwatchControl::LapReset if running => StopwatchCommand::Lap,
                        StopwatchControl::LapReset if exists => StopwatchCommand::Reset,
                        StopwatchControl::LapReset => return true,
                        StopwatchControl::StartPause if running => StopwatchCommand::Pause,
                        StopwatchControl::StartPause => StopwatchCommand::Start,
                    };
                    if cmd == StopwatchCommand::Start && self.panel == Some(Panel::Stopwatch) {
                        // From Control Centre: once started it is a live activity.
                        self.panel = None;
                    }
                    return self.stopwatch_command(cmd, t);
                }
                if let Some(c) = self.timer_control.take() {
                    if self.timer_control_at(x, y, t) != Some(c) {
                        return true;
                    }
                    let running = self.timer.as_ref().is_some_and(|tm| tm.running());
                    let cmd = match c {
                        TimerControl::PauseResume if running => TimerCommand::Pause,
                        TimerControl::PauseResume => TimerCommand::Resume,
                        TimerControl::Stop => TimerCommand::Stop,
                    };
                    return self.timer_command(cmd, t);
                }
                if let Some(b) = self.hog_press.take() {
                    return if self.hog_button_at(x, y, t) == Some(b) { self.hog_act(b, t) } else { true };
                }
                if let Some(tune) = self.tune.take() {
                    self.tune_to(tune, x, y, t);
                    match tune {
                        content::Tune::Brightness => {
                            self.brightness_out = self.brightness;
                            self.brightness_set_at = t;
                        }
                        // An app's volume is set once, when its slider is let go.
                        content::Tune::App(i) => {
                            if let Some(a) = self.mixer.get(i) {
                                let pct = (a.level.clamp(0.0, 1.0) * 100.0).round() as u8;
                                self.ui_actions.push(UiAction::SetAppVolume(a.id.clone(), pct));
                            }
                        }
                        content::Tune::Volume => {}
                    }
                    return true;
                }
                if let Some(h) = self.conn_hit.take() {
                    return if self.conn_hit_at(x, y, t) == Some(h) { self.conn_act(h, t) } else { true };
                }
                if let Some(c) = self.alarm_control.take() {
                    return match c {
                        _ if self.alarm_control_at(x, y, t) != Some(c) => true, // released elsewhere
                        AlarmControl::Snooze => self.snooze_alarm(t),
                        AlarmControl::Stop => self.stop_alarm(t),
                    };
                }
                if let Some(c) = self.nav_control.take() {
                    if self.nav_control_at(x, y, t) == Some(c) {
                        self.nav_actions.push(c);
                    }
                    return true;
                }
                if let Some(c) = self.control.take() {
                    let scrub = self.scrub.take();
                    let media = self.activities.media();
                    let command = match c {
                        Control::Volume => None,
                        Control::Scrub => {
                            scrub.zip(media.and_then(|m| m.duration)).map(|(f, d)| MediaCommand::SeekTo(f * d))
                        }
                        _ if self.control_at(x, y, t) != Some(c) => None, // released elsewhere
                        Control::PlayPause => Some(MediaCommand::PlayPause),
                        Control::Next => Some(MediaCommand::Next),
                        Control::Previous => Some(MediaCommand::Previous),
                    };
                    self.commands.extend(command);
                    return true;
                }
                match self.press.take() {
                    Some(p) if !p.long_fired => {
                        // A finished download (or a script's link): tapping its card opens it.
                        if self.island.presentation().is_open() {
                            if let OpenContent::Custom(c) = self.open_content(&self.live(t)) {
                                if let Some(target) = c.open.clone() {
                                    self.ui_actions.push(UiAction::Path(target));
                                }
                            }
                        }
                        self.signal(Signal::Click, t)
                    }
                    _ => false,
                }
            }
            // Right-click: the menu (Settings, hide, pause pop-ups, lyrics, quit).
            Event::PointerDown { x, y, button: Button::Secondary } if self.hit(x, y, t) => {
                self.press = None;
                if self.menu && self.island.presentation().is_open() {
                    self.menu = false;
                    return self.signal(Signal::Escape, t);
                }
                self.menu = true;
                self.panel = None;
                self.home = false;
                if self.island.presentation().is_open() {
                    self.sync_live(t);
                    true
                } else {
                    self.signal(Signal::Click, t)
                }
            }
            Event::Key(Key::Escape) => self.signal(Signal::Escape, t),
            Event::Hotkey(crate::platform::HOTKEY_LAUNCHER) => {
                self.ui_actions.push(UiAction::Launcher);
                false
            }
            Event::Hotkey(crate::platform::HOTKEY_NOTE) => {
                self.ui_actions.push(UiAction::QuickNote);
                false
            }
            Event::Hotkey(_) => self.toggle(t),
            Event::Fullscreen(on) => {
                self.fullscreen = on;
                self.update_shown(t)
            }
            Event::FrontApp(name) => {
                self.front_app = name;
                self.update_shown(t)
            }
            Event::CapsLock(on) => self.report(Report::Hud(Hud::CapsLock(on)), t),
            Event::DragOver { x, y } => self.drag_over(x, y, t),
            Event::A11yPress(button) => self.a11y_press(button, t),
            Event::DragLeave => self.drag_over(f64::NAN, f64::NAN, t),
            Event::Scroll { dy, .. }
                if self.hovered && self.island.presentation().is_open() && self.panel.is_some() =>
            {
                let p = self.panel.unwrap_or(Panel::Wifi);
                self.scroll_list(p, dy)
            }
            Event::Scroll { dy, .. } if self.hovered && self.over_timer_start(t) => self.scroll_timer(dy),
            Event::Scroll { dx, dy } if self.hovered => self.scroll(dx, dy, t),
            Event::Redraw | Event::ScaleChanged(_) => true,
            _ => false,
        }
    }

    /// Advance timers. Returns true if anything changed.
    pub fn tick(&mut self, t: f64) -> bool {
        self.rewind.forget_old(t);
        self.push_desk(t);
        let mut changed = self.timer_tick(t);
        // The pointer has rested on the empty island: grow it.
        if self.hover_since.is_some_and(|since| t >= since + HOVER_DELAY) {
            self.hover_since = None;
            if self.hovered && self.press.is_none() && self.island.presentation() == Presentation::Idle {
                changed |= self.signal(Signal::PointerEnter, t);
            }
        }
        if self.hidden_until.is_some_and(|h| t >= h) {
            self.hidden_until = None;
            changed = true;
        }
        if self.quiet_until.is_some_and(|q| t >= q) {
            self.quiet_until = None;
            changed = true;
        }
        // The sleep timer: pause what's playing, once.
        if self.sleep_at.is_some_and(|at| t >= at) {
            self.sleep_at = None;
            if self.activities.media().is_some_and(|m| m.playing && m.caps.play_pause) {
                self.commands.push(MediaCommand::PlayPause);
            }
            changed = true;
        }
        changed |= self.sync_live(t);
        changed |= self.update_shown(t);
        // A running stopwatch redraws as its shown digits change: tenths on
        // its card, seconds on the pill.
        let shown = match &self.stopwatch {
            Some(sw) if sw.running() && self.shown.value(t) > 0.01 => {
                let e = sw.elapsed(t);
                if self.stopwatch_card_open(t) {
                    (e * 10.0).floor() as i64 * 2 + 1
                } else {
                    e.floor() as i64 * 2
                }
            }
            _ => -1,
        };
        if shown != self.stopwatch_shown {
            self.stopwatch_shown = shown;
            changed = true;
        }
        // A call on screen shows its length: redraw as each second passes.
        let sec = match self.live(t).iter().find_map(|l| if let Live::Call(c) = l { Some(c.since) } else { None }) {
            Some(since) if self.shown.value(t) > 0.01 => (t - since).floor() as i64,
            _ => -1,
        };
        if sec != self.call_sec {
            self.call_sec = sec;
            changed = true;
        }
        if std::mem::take(&mut self.pending_peek) && !self.island.presentation().is_open() {
            // A focus phase changed: open briefly, then close by itself.
            changed |= self.signal(Signal::Click, t);
            self.left_open_at = Some(t);
        }
        if let Some(p) = &mut self.press {
            if !p.long_fired && t - p.at >= LONG_PRESS_SECS {
                p.long_fired = true;
                changed |= self.signal(Signal::LongPress, t);
            }
        }
        if let Some(left) = self.left_open_at {
            if t - left >= AUTO_COLLAPSE_SECS {
                self.left_open_at = None;
                changed |= self.signal(Signal::AutoCollapse, t);
            }
        }
        let signals = self.demo.signals();
        if !signals.is_empty() && t >= self.demo_next {
            self.demo_next += self.demo.period();
            let s = signals[self.demo_step % signals.len()];
            self.demo_step += 1;
            changed |= self.signal(s, t);
        }
        changed
    }

    pub fn animating(&self, t: f64) -> bool {
        !(self.w.is_settled(t)
            && self.h.is_settled(t)
            && self.r.is_settled(t)
            && self.bubble.is_settled(t)
            && self.shown.is_settled(t))
    }

    /// How often to draw while something moves on its own: 60 fps for the
    /// shape, 60 fps for a waveform (30 in Light, and not at all with
    /// Power saver); None when nothing moves (zero wakeups).
    pub fn frame_interval(&self, t: f64) -> Option<Duration> {
        if self.animating(t) {
            return Some(FRAME);
        }
        // Hidden (over a fullscreen video, say): a waveform nobody sees
        // mustn't keep waking the computer.
        if self.shown.value(t) < 0.01 {
            return None;
        }
        let ambient = self.ambient_frame();
        let live = self.live(t);
        // An activity without a known amount animates its ring while shown.
        if self.activities.custom().first().is_some_and(|c| c.progress.is_none())
            && matches!(live.first(), Some(Live::Custom(_)))
            && self.has_content(t)
        {
            return ambient;
        }
        // The bell swings while an alarm rings and is on screen.
        if self.activities.alarm().is_some() && self.has_content(t) {
            return ambient;
        }
        let playing = self.activities.media().is_some_and(|m| m.playing);
        // Lyrics glide at 60 fps while they move: sliding to the next line,
        // or scrolling across one too long for the bar (about 7 px a letter).
        // Power saver halves that; the lines still have to change.
        if let (true, Some(l), Some(m)) = (playing, self.song_lyrics(), self.activities.media()) {
            let pos = self.lyrics_pos(m, t);
            let long = self.lyrics_in_bar(&live)
                && l.current(pos)
                    .is_some_and(|i| l.text(i).chars().count() as f64 * 7.0 > content::COMPACT_LYRICS_W - 90.0);
            if (islet_core::lyrics::sliding(l, pos) || long) && self.has_content(t) {
                return Some(if ambient.is_some() { FRAME } else { WAVE_FRAME });
            }
        }
        let compact_wave = matches!(live.first(), Some(Live::Media(_))) && self.compact_opacity(t, &live) > 0.0;
        let card_wave = self.expanded_opacity(t) > 0.0 && matches!(self.open_content(&live), OpenContent::Media(_));
        match (playing, card_wave, compact_wave) {
            (true, true, _) => ambient.or(Some(SAVER_TICK)),
            (true, false, true) => ambient,
            _ => None,
        }
    }

    /// Seconds from `t` until the next timer, if any.
    pub fn next_timer(&self, t: f64) -> Option<f64> {
        let mut next: Option<f64> = None;
        let mut at = |deadline: f64| next = Some(next.map_or(deadline, |n: f64| n.min(deadline)));
        if let Some(p) = &self.press {
            if !p.long_fired {
                at(p.at + LONG_PRESS_SECS);
            }
        }
        if let Some(left) = self.left_open_at {
            at(left + AUTO_COLLAPSE_SECS);
        }
        if let Some(since) = self.hover_since {
            at(since + HOVER_DELAY);
        }
        if self.demo != Demo::None {
            at(self.demo_next);
        }
        if let Some(change) = self.activities.next_change(t) {
            at(change);
        }
        // The clock wakes the island once a minute, and only while it is shown.
        if let Some(now) = self.clock.filter(|_| self.clock_shown(t)) {
            at(t + secs_to_next_minute(&now));
        }
        // The seconds face ticks, on the second.
        if self.seconds_ticking(t) {
            at(t + (1.0 - self.wall.fract()).max(0.02) + 0.01);
        }
        // A call on screen ticks each second.
        if let Some(since) = self.live(t).iter().find_map(|l| if let Live::Call(c) = l { Some(c.since) } else { None })
        {
            if self.shown.value(t) > 0.01 {
                at(since + (t - since).floor() + 1.0);
            }
        }
        if let Some(sw) = self.stopwatch.as_ref().filter(|_| self.shown.value(t) > 0.01) {
            if let Some(next) = sw.next_tick(t, self.stopwatch_card_open(t)) {
                at(next);
            }
        }
        // A running timer redraws as each second passes (and ends on time).
        if let Some(tm) = self.timer.as_ref().filter(|tm| tm.running()) {
            let rem = tm.remaining(t);
            at(t + (rem - rem.ceil() + 1.0).min(rem).max(0.01));
        }
        // Calendar: wake exactly when "up next" appears or goes, and each
        // minute while it shows (its "in 8 min" label).
        if !self.soon.is_empty() {
            if let Some(change) = islet_core::calendar::next_change(&self.soon, self.wall as i64) {
                at(t + (change as f64 - self.wall).max(0.0));
            }
            if let Some(Live::Event { starts_at, .. }) =
                self.activities.live(t).iter().find(|l| matches!(l, Live::Event { .. }))
            {
                let rem = starts_at - t;
                if rem > 0.0 {
                    at(t + rem.rem_euclid(60.0) + 0.05);
                }
            }
        }
        for deadline in [self.hidden_until, self.quiet_until, self.sleep_at].into_iter().flatten() {
            at(deadline);
        }
        // Alarms are checked each minute, only while one is set.
        if let Some(secs) = self.clock.and_then(|now| self.alarms.next_check(&now)) {
            at(t + secs);
        }
        next.map(|n| (n - t).max(0.0))
    }

    fn pill_at(&self, w: f64, h: f64) -> Rect {
        use islet_core::geometry::Placement;
        // In a corner the island keeps a small margin from the screen's
        // side; at the bottom it grows upward.
        let x = match self.placement {
            Placement::TopLeft => CORNER_MARGIN,
            Placement::TopRight => WINDOW.0 - w - CORNER_MARGIN,
            Placement::Top | Placement::Bottom => (WINDOW.0 - w) / 2.0,
        };
        let y = if self.placement.from_bottom() { WINDOW.1 - h } else { self.top };
        Rect::new(x, y, w, h)
    }

    /// Where on its display the island sits (it starts there: see main).
    pub fn set_placement(&mut self, p: islet_core::geometry::Placement, t: f64) {
        self.placement = p;
        let dims = self.target_dims(self.island.presentation(), t);
        for (a, v) in [(&mut self.w, dims.0), (&mut self.h, dims.1), (&mut self.r, dims.2)] {
            a.snap(v);
        }
        self.anim_region = self.target_bounds();
    }

    /// Where the pill is heading. Buttons are hit-tested here, so a tap
    /// lands on its button while the card is still settling instead of
    /// counting as a tap on the card (which closes it).
    fn settled_pill(&self) -> Rect {
        self.pill_at(self.w.target().max(0.0), self.h.target().max(0.0))
    }

    pub fn pill_rect(&self, t: f64) -> Rect {
        self.pill_at(self.w.value(t).max(0.0), self.h.value(t).max(0.0))
    }

    /// The detached circle, while it is (or is becoming) visible.
    fn bubble_circle(&self, t: f64) -> Option<Circle> {
        let p = self.pill_rect(t);
        // The circle only separates while the pill is capsule-height: it is
        // pulled in as the pill grows into a card and buds off only once a
        // card has shrunk back, so it never pokes out of a big corner.
        let c = ((BUBBLE_MAX_H - p.h) / (BUBBLE_MAX_H - MINIMAL_CIRCLE)).clamp(0.0, 1.0);
        let off = self.bubble.value(t) * c * c * (3.0 - 2.0 * c);
        if off.abs() < 0.25 {
            return None; // merged: hidden inside the pill
        }
        // Anchored on the centre of the top-right corner's circle, so a merged
        // bubble is always fully inside the outline.
        let corner = self.r.value(t).max(0.0).min(p.w / 2.0).min(p.h / 2.0);
        let r = MINIMAL_CIRCLE / 2.0;
        Some(Circle { x: (p.right() - corner + off) as f32, y: (p.y + corner.max(r)) as f32, r: r as f32 })
    }

    /// Pill plus bubble.
    fn bounds(&self, t: f64) -> Rect {
        let pill = self.pill_rect(t);
        match self.bubble_circle(t) {
            Some(c) => pill.union(&circle_rect(c)),
            None => pill,
        }
    }

    fn target_bounds(&self) -> Rect {
        let pill = self.pill_at(self.w.target(), self.h.target());
        if self.bubble.target() > 0.0 {
            let r = MINIMAL_CIRCLE / 2.0;
            let cx = pill.right() - r + self.bubble.target();
            pill.union(&Rect::new(cx - r, pill.y, 2.0 * r, 2.0 * r))
        } else {
            pill
        }
    }

    /// Is (x, y) on the island (pill or bubble)?
    fn hit(&self, x: f64, y: f64, t: f64) -> bool {
        if !(x.is_finite() && y.is_finite()) {
            return false;
        }
        let in_bubble = self.bubble_circle(t).is_some_and(|c| {
            let (dx, dy) = (x - c.x as f64, y - c.y as f64);
            dx * dx + dy * dy <= (c.r as f64) * (c.r as f64)
        });
        self.pill_rect(t).contains(x, y) || in_bubble
    }

    /// Where pointer input should be accepted. While animating it covers both
    /// ends of the animation, so it changes twice per transition, not per frame.
    pub fn input_region(&self, t: f64) -> Rect {
        let r = if self.animating(t) { self.anim_region } else { self.target_bounds() };
        r.inflate(1.0)
    }

    /// What the island is made of: the chosen style (black, tinted,
    /// glass…). A notched Mac stays black to match its notch.
    fn skin(&self) -> islet_render::Skin {
        if self.notch.is_some() {
            return islet_render::Skin::default();
        }
        // While a song plays, a border in its cover's colour (Settings → Look).
        let border = self
            .activities
            .media()
            .filter(|m| self.prefs.album_border && m.playing)
            .and_then(|m| m.art.as_ref())
            .map(|a| content::brighten(a.dominant));
        let (color, alpha, glass) = islet_core::prefs::style_body(&self.prefs.style, self.prefs.tint_rgb());
        // While music plays, a glow in its cover's colour.
        let glow = self
            .activities
            .media()
            .filter(|m| self.prefs.album_glow && m.playing)
            .and_then(|m| m.art.as_ref())
            .map(|a| content::brighten(a.dominant));
        islet_render::Skin { color, alpha, glass, glow, border }
    }

    /// What the empty island shows (Settings → Look).
    fn clock_face(&self) -> content::ClockFace {
        content::ClockFace::from_pref(&self.prefs.clock_face)
    }

    /// The seconds face is ticking on the empty island (not with Power
    /// saver, which shows the plain time instead of waking every second).
    fn seconds_ticking(&self, t: f64) -> bool {
        self.clock_face() == content::ClockFace::Seconds
            && self.limits().ambient_fps > 0
            && self.idle_clock_opacity(t, &self.live(t)) > 0.0
    }

    /// Square top corners: a Mac's notch, or the "notch" shape
    /// while the island touches the top of the screen.
    fn flat_top(&self) -> bool {
        self.notch.is_some() || (self.prefs.shape == "notch" && self.top <= 0.0 && !self.placement.from_bottom())
    }

    pub fn frame(&self, t: f64) -> PillFrame {
        let r = self.pill_rect(t);
        PillFrame {
            shape: Squircle {
                x: r.x as f32,
                y: r.y as f32,
                w: r.w as f32,
                h: r.h as f32,
                radius: self.r.value(t).max(0.0) as f32,
                smoothing: SMOOTHING,
            },
            bubble: self.bubble_circle(t),
            highlight: 0.0,
            flat_top: self.flat_top(),
            opacity: self.shown.value(t).clamp(0.0, 1.0) as f32,
            skin: self.skin(),
        }
    }
}

/// Space beside the notch for compact content (art on the left, waveform
/// or ring on the right); the notch itself hides whatever is drawn there.
const NOTCH_SIDE: f64 = 46.0;
/// The physical notch's bottom corner radius (approximate).
const NOTCH_R: f64 = 9.0;

/// Sizes when wrapping a notch of `nw` × `nh`.
fn notch_dims(p: Presentation, (w, h, r): (f64, f64, f64), nw: f64, nh: f64) -> (f64, f64, f64) {
    match p {
        Presentation::Idle => (nw, nh, NOTCH_R),
        Presentation::Peek => (nw + 12.0, nh + 3.0, NOTCH_R + 2.0),
        // The tall volume / brightness card hangs below the notch.
        Presentation::Compact if h > 2.0 * nh + 40.0 => (w.max(nw + 40.0), h + nh, r),
        Presentation::Compact => (w.max(nw + 2.0 * NOTCH_SIDE), nh, NOTCH_R + 4.0),
        Presentation::Minimal => (nw + 2.0 * NOTCH_SIDE - 12.0, nh, NOTCH_R + 4.0),
        Presentation::Expanded | Presentation::Large => (w.max(nw + 40.0), h + nh, r),
    }
}

fn circle_rect(c: Circle) -> Rect {
    let (x, y, r) = (c.x as f64, c.y as f64, c.r as f64);
    Rect::new(x - r, y - r, 2.0 * r, 2.0 * r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use islet_core::activity::{BatteryDevice, DeviceKind, MediaCaps, PEEK_CONNECTED};
    use Presentation::*;

    fn centre(app: &App, t: f64) -> (f64, f64) {
        let r = app.pill_rect(t);
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn click(app: &mut App, t: f64) {
        let (x, y) = centre(app, t);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, t);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, t + 0.05);
    }

    fn texts(app: &App, t: f64, engine: &mut TextEngine) -> Vec<String> {
        app.elements(t, engine)
            .into_iter()
            .filter_map(|e| if let Element::Text(i) = e { Some(i.text) } else { None })
            .collect()
    }

    fn song(playing: bool) -> MediaInfo {
        MediaInfo {
            source: "test".into(),
            app_name: "Player".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            playing,
            position: Some(30.0),
            position_at: 0.0,
            duration: Some(180.0),
            rate: 1.0,
            caps: MediaCaps { play_pause: true, next: true, previous: true, seek: true },
            ..MediaInfo::default()
        }
    }

    fn buds() -> BatteryDevice {
        BatteryDevice {
            id: "b".into(),
            name: "Earbuds".into(),
            kind: DeviceKind::Earbuds,
            percent: 87,
            charging: false,
            parts: vec![],
        }
    }

    const NOW: LocalTime = LocalTime { year: 2026, month: 11, day: 4, weekday: 3, hour: 14, minute: 5, second: 42 };

    fn lyrics() -> Arc<islet_core::lyrics::Lyrics> {
        Arc::new(islet_core::lyrics::parse_lrc(
            "[00:29.00]Before the light\n[00:31.00]Hold on to the night\n[00:35.00]Every word you sing\n[00:40.00]Fades into the sky\n",
        ))
    }

    fn lyrics_on() -> IslandPrefs {
        IslandPrefs { lyrics: true, ..IslandPrefs::default() }
    }

    /// Lyric lines on the strip: (text, opacity).
    fn strip_lines(app: &App, t: f64, engine: &mut TextEngine) -> Vec<(String, f32)> {
        app.elements(t, engine)
            .into_iter()
            .filter_map(|e| match e {
                Element::Text(i) if i.window.is_some() => Some((i.text, i.style.opacity)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn synced_lyrics_run_through_the_bar() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.report(Report::Media(Some(song(true))), 0.0);
        assert_eq!(app.lyrics_wanted(), None, "nothing is looked up until lyrics are turned on");
        app.set_prefs(lyrics_on());
        let want = app.lyrics_wanted().expect("the playing song");
        assert_eq!((want.title.as_str(), want.artist.as_str(), want.duration), ("Song", "Artist", Some(180)));

        // Another song's lyrics don't show.
        app.report(Report::Lyrics("someone\u{1f}else".into(), Some(lyrics())), 1.0);
        assert!((app.pill_rect(3.0).w - content::COMPACT_MEDIA_W).abs() < 0.5);
        assert!(strip_lines(&app, 3.0, &mut engine).is_empty());

        // This song's do: the bar widens and the line being sung is lit.
        app.report(Report::Lyrics(want.key(), Some(lyrics())), 3.0);
        let t = 6.0; // 36 s into the song: "Every word" is being sung
        assert!((app.pill_rect(t).w - content::COMPACT_LYRICS_W).abs() < 0.5);
        let lines = strip_lines(&app, t, &mut engine);
        let lit = lines.iter().find(|(s, _)| s == "Every word you sing").map(|l| l.1);
        assert!(lit.is_some_and(|o| o > 0.99), "{lines:?}");
        let dim = lines.iter().find(|(s, _)| s == "Hold on to the night" || s == "Fades into the sky");
        assert!(dim.is_some_and(|(_, o)| *o > 0.2 && *o < 0.5), "lines not being sung stay visible, dimmer: {lines:?}");
        // The strip slides at 60 fps as a new line starts, then calms down.
        app.set_low_end(true);
        assert_eq!(app.frame_interval(10.0 - islet_core::lyrics::LEAD + 0.1), Some(FRAME));
        assert_eq!(app.frame_interval(12.0), Some(WAVE_FRAME), "light: back to 30 fps");
        app.set_low_end(false);

        // Music keeps the island visible even with hover-only on.
        app.set_prefs(IslandPrefs { auto_hide: true, ..lyrics_on() });
        app.tick(12.0);
        assert_eq!(app.frame(13.0).opacity, 1.0);

        // Turning lyrics off forgets them and the bar goes back to normal.
        app.set_prefs(IslandPrefs::default());
        app.tick(13.0);
        assert!((app.pill_rect(16.0).w - content::COMPACT_MEDIA_W).abs() < 0.5);
        assert_eq!(app.lyrics_wanted(), None);
    }

    #[test]
    fn lyrics_on_the_now_playing_card_and_not_beside_a_notch() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_prefs(lyrics_on());
        app.report(Report::Media(Some(song(true))), 0.0);
        let key = app.lyrics_wanted().unwrap().key();
        app.report(Report::Lyrics(key.clone(), Some(lyrics())), 0.0);
        click(&mut app, 1.0);
        let t = 4.0;
        let want_h = MEDIA_H + content::CARD_HEADER_H + content::CARD_LYRICS_H;
        assert!((app.pill_rect(t).h - want_h).abs() < 0.01);
        let shown = texts(&app, t, &mut engine);
        assert!(shown.iter().any(|s| s == "Hold on to the night") && shown.iter().any(|s| s == "Every word you sing"));

        // Songs without synced lyrics: the plain card.
        app.report(Report::Lyrics(key, None), 5.0);
        assert!((app.pill_rect(9.0).h - MEDIA_H - content::CARD_HEADER_H).abs() < 0.01);

        // A notch would hide the middle of each line: no lyrics in the bar.
        let mut notched = App::new(Demo::None, false);
        notched.set_notch(Some((200.0, 32.0)), 0.0);
        notched.set_prefs(lyrics_on());
        notched.report(Report::Media(Some(song(true))), 0.0);
        let key = notched.lyrics_wanted().unwrap().key();
        notched.report(Report::Lyrics(key, Some(lyrics())), 0.0);
        assert!(strip_lines(&notched, 4.0, &mut engine).is_empty());
    }

    #[test]
    fn control_centre_from_an_activity_and_back() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.report(Report::Media(Some(song(true))), 0.0);
        click(&mut app, 1.0);
        let t = 4.0;
        let cr = app.content_rect(app.pill_rect(t));
        assert!(texts(&app, t, &mut engine).iter().any(|s| s == "Control Centre"));

        // "‹ Control Centre" opens the clock card with Wi-Fi, Bluetooth…
        press(&mut app, content::home_button(cr), t);
        assert_eq!(app.take_conn_commands(), [ConnCommand::Status]);
        let t = 8.0;
        assert!((app.pill_rect(t).h - CLOCK_H).abs() < 0.01);
        let shown = texts(&app, t, &mut engine);
        assert!(shown.iter().any(|s| s == "Wi-Fi") && shown.iter().any(|s| s == "Now Playing"), "{shown:?}");

        // Into the Wi-Fi list; its back button returns to Control Centre.
        let cr = app.content_rect(app.pill_rect(t));
        press(&mut app, content::clock_chips(cr, ClockRow::default())[0].0, t);
        let t = 12.0;
        assert!(texts(&app, t, &mut engine).iter().any(|s| s == "Wi-Fi"));
        let r = content::back_button(app.content_rect(app.pill_rect(t)));
        press(&mut app, r, t);
        let t = 16.0;
        assert!((app.pill_rect(t).h - CLOCK_H).abs() < 0.01, "back on Control Centre");

        // "Now Playing ›" goes back to the music.
        assert!(app.accessibility(t).buttons.iter().any(|(n, _)| n == "Back to Now Playing"));
        let r = content::return_button(app.content_rect(app.pill_rect(t)));
        press(&mut app, r, t);
        let t = 20.0;
        assert!((app.pill_rect(t).h - MEDIA_H - content::CARD_HEADER_H).abs() < 0.01);

        // Control Centre lasts until the island closes.
        let r = content::home_button(app.content_rect(app.pill_rect(t)));
        press(&mut app, r, t);
        app.handle(Event::Key(Key::Escape), 21.0);
        click(&mut app, 25.0);
        assert!((app.pill_rect(29.0).h - MEDIA_H - content::CARD_HEADER_H).abs() < 0.01, "reopens on the music");
    }

    #[test]
    fn hover_only_island_hides_until_the_pointer_arrives() {
        let mut app = App::new(Demo::None, false);
        assert_eq!(app.frame(0.0).opacity, 1.0, "always shown by default");
        app.set_prefs(IslandPrefs { auto_hide: true, ..IslandPrefs::default() });
        assert!(app.tick(0.0));
        assert!(app.frame(2.0).opacity < 0.01);
        assert!(!app.animating(2.0) && app.frame_interval(2.0).is_none(), "hidden and idle: no wakeups");

        // The hidden island still notices the pointer and slides out.
        let (x, y) = centre(&app, 2.0);
        assert!(app.input_region(2.0).contains(x, y));
        app.handle(Event::PointerMove { x, y }, 2.0);
        assert!(app.frame(3.0).opacity > 0.99, "shows at once");
        app.tick(2.0 + HOVER_DELAY);
        assert_eq!(app.presentation(), Peek, "and grows once the pointer rests");
        app.handle(Event::PointerLeave, 3.0);
        assert!(app.frame(5.0).opacity < 0.01, "and hides again when it leaves");

        // Anything live shows; switching the setting off shows the island.
        app.report(Report::Hud(Hud::CapsLock(true)), 5.0);
        assert!(app.frame(6.0).opacity > 0.99);
        let mut plain = App::new(Demo::None, false);
        plain.set_prefs(IslandPrefs { auto_hide: true, ..IslandPrefs::default() });
        plain.tick(0.0);
        plain.set_prefs(IslandPrefs::default());
        plain.tick(2.0);
        assert!(plain.frame(4.0).opacity > 0.99);
    }

    #[test]
    fn the_volume_slider_sets_the_volume_without_a_pop_up() {
        let mut app = App::new(Demo::None, false);
        app.report(Report::Media(Some(song(true))), 0.0);
        app.report(Report::Volume(0.3, false), 0.0);
        click(&mut app, 1.0);
        let t = 5.0;
        let card = app.card_rect(t);
        let (slider, _) = content::media_controls(card, true).into_iter().find(|(_, c)| *c == Control::Volume).unwrap();
        let y = slider.y + slider.h / 2.0;
        app.handle(Event::PointerDown { x: slider.x + 10.0, y, button: Button::Primary }, t);
        assert_eq!(app.take_volume(), Some(0.0));
        app.handle(Event::PointerMove { x: slider.right() - 10.0, y }, t + 0.1);
        assert_eq!(app.take_volume(), Some(1.0));
        app.handle(Event::PointerUp { x: slider.right() - 10.0, y, button: Button::Primary }, t + 0.2);
        assert_eq!(app.presentation(), Expanded, "dragging the slider doesn't close the card");
        assert!(app.take_commands().is_empty());
        // The system echoes the change: no volume pop-up for it.
        app.report(Report::Hud(Hud::Volume { level: 1.0, muted: false }), t + 0.3);
        assert!(!app.live(t + 0.4).iter().any(|l| matches!(l, Live::Hud(_))));
        // A change from the keyboard later does pop up.
        app.report(Report::Hud(Hud::Volume { level: 0.8, muted: false }), t + 5.0);
        assert!(app.live(t + 5.1).iter().any(|l| matches!(l, Live::Hud(_))));
    }

    fn zoom_call() -> Report {
        Report::Privacy(islet_core::activity::Privacy { camera: None, mic: Some(vec!["Zoom".into()]) })
    }

    #[test]
    fn a_call_shows_its_length_and_mutes_the_microphone() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.report(zoom_call(), 0.0);
        app.tick(0.0);
        assert!(app.call_active());
        assert_eq!(app.presentation(), Idle, "not for the first moment");
        app.tick(islet_core::activity::CALL_AFTER);
        assert_eq!(app.presentation(), Compact);
        let shown = texts(&app, 65.0, &mut engine);
        assert!(shown.iter().any(|s| s == "Zoom") && shown.iter().any(|s| s == "1:05"), "{shown:?}");
        let wake = app.next_timer(65.2).unwrap();
        assert!((wake - 0.8).abs() < 1e-6, "ticks on the second: {wake}");

        // Open it and mute.
        click(&mut app, 70.0);
        let t = 74.0;
        let r = content::call_mute_button(app.card_rect(t));
        press(&mut app, r, t);
        assert_eq!(app.take_mic_commands(), [MicCommand::Set(true)]);
        assert!(app.accessibility(t + 1.0).buttons.iter().any(|(n, _)| n == "Unmute microphone"));
        assert!(texts(&app, t + 1.0, &mut engine).iter().any(|s| s.starts_with("Muted")));
        // The microphone goes off: the call ends.
        app.report(Report::Privacy(Default::default()), 80.0);
        assert!(!app.call_active());
        // Switched off in Settings: no call activity.
        let mut off = App::new(Demo::None, false);
        off.set_prefs(IslandPrefs { calls: false, ..IslandPrefs::default() });
        off.report(zoom_call(), 0.0);
        off.tick(10.0);
        assert_eq!(off.presentation(), Idle);
    }

    fn right_click(app: &mut App, t: f64) {
        let (x, y) = centre(app, t);
        app.handle(Event::PointerDown { x, y, button: Button::Secondary }, t);
    }

    fn menu_row(app: &App, t: f64, action: content::MenuAction) -> Rect {
        let items = app.menu_items(t);
        let i = items.iter().position(|m| m.action == action).expect("in the menu");
        content::menu_rows(app.content_rect(app.pill_rect(t)), items.len())[i]
    }

    #[test]
    fn sleep_timer_pauses_the_music_once() {
        use content::MenuAction;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        right_click(&mut app, 0.0);
        assert!(!app.menu_items(1.0).iter().any(|m| m.action == MenuAction::Sleep), "nothing playing: no sleep timer");
        app.handle(Event::Key(Key::Escape), 1.0);

        app.report(Report::Media(Some(song(true))), 2.0);
        app.tick(2.0);
        right_click(&mut app, 3.0);
        let detail = |app: &App, t: f64| {
            app.menu_items(t).into_iter().find(|m| m.action == MenuAction::Sleep).and_then(|m| m.detail)
        };
        assert_eq!(detail(&app, 6.0).as_deref(), Some("Off"));
        // Taps step through 15, 30, 45 and 60 minutes, then off again.
        for want in ["15 min left", "30 min left", "45 min left", "60 min left", "Off"] {
            let row = menu_row(&app, 6.0, MenuAction::Sleep);
            press(&mut app, row, 6.0);
            assert_eq!(detail(&app, 6.1).as_deref(), Some(want));
        }
        let row = menu_row(&app, 6.0, MenuAction::Sleep);
        press(&mut app, row, 6.0);
        assert!(texts(&app, 10.0, &mut engine).contains(&"Sleep timer".to_string()));
        assert_eq!(app.presentation(), Expanded, "choosing a length keeps the menu open");
        assert!(content::menu_height(7) <= WINDOW.1, "the longest menu fits the window");

        // It wakes the island exactly then, pauses once, and is done.
        app.handle(Event::Key(Key::Escape), 11.0);
        let due = 6.05 + 15.0 * 60.0; // the tap's release is what counts
        assert!(app.next_timer(due - 5.0).is_some_and(|w| w <= 5.0 + 1e-6));
        app.tick(due - 1.0);
        assert!(app.take_commands().is_empty());
        app.tick(due + 0.1);
        assert_eq!(app.take_commands(), [MediaCommand::PlayPause]);
        app.tick(due + 5.0);
        assert!(app.take_commands().is_empty() && app.sleep_at.is_none());

        // Already paused when it's due: nothing to do.
        app.sleep_at = Some(due + 10.0);
        app.report(Report::Media(Some(song(false))), due + 6.0);
        app.tick(due + 11.0);
        assert!(app.take_commands().is_empty());
    }

    #[test]
    fn the_menu_hides_the_island_pauses_pop_ups_and_times_lyrics() {
        use content::MenuAction;
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        // Hide for an hour: gone (even the clock), back when pointed at,
        // and by itself after the hour.
        right_click(&mut app, 0.0);
        let r = menu_row(&app, 4.0, MenuAction::Hide);
        press(&mut app, r, 4.0);
        assert_eq!(app.presentation(), Idle);
        assert!(app.frame(6.0).opacity < 0.01);
        assert!(app.next_timer(6.0).is_some_and(|s| s <= QUIET_SECS));
        app.tick(5.0 + QUIET_SECS);
        assert!(app.frame(5.0 + QUIET_SECS + 2.0).opacity > 0.99, "back after the hour");

        // Pause pop-ups: a volume change or a headset doesn't pop up.
        let t = 4000.0;
        right_click(&mut app, t);
        let r = menu_row(&app, t + 4.0, MenuAction::Quiet);
        press(&mut app, r, t + 4.0);
        app.handle(Event::Key(Key::Escape), t + 5.0);
        app.report(Report::Hud(Hud::Volume { level: 0.5, muted: false }), t + 9.0);
        app.report(Report::DeviceConnected(buds()), t + 9.0);
        assert!(app.live(t + 9.5).is_empty(), "quiet");
        assert_eq!(app.presentation(), Idle);

        // Lyrics: the switch, and timing for this song.
        app.report(Report::Media(Some(song(true))), t + 10.0);
        right_click(&mut app, t + 11.0);
        let r = menu_row(&app, t + 15.0, MenuAction::Lyrics);
        press(&mut app, r, t + 15.0);
        assert!(app.prefs.lyrics);
        assert_eq!(app.take_ui_actions(), [UiAction::SetSwitch("lyrics", true)]);
        let key = app.lyrics_wanted().unwrap().key();
        app.report(Report::Lyrics(key, Some(lyrics())), t + 15.0);
        let row = menu_row(&app, t + 19.0, MenuAction::LyricsTiming);
        let (_, plus) = content::menu_stepper(row);
        press(&mut app, plus, t + 19.0);
        press(&mut app, plus, t + 19.5);
        let m = app.activities.media().unwrap().clone();
        assert!((app.lyrics_pos(&m, t + 20.0) - (m.position_now(t + 20.0).unwrap() - 1.0)).abs() < 1e-9);
        let item = app.menu_items(t + 20.0).into_iter().find(|m| m.action == MenuAction::LyricsTiming).unwrap();
        assert_eq!(item.detail.as_deref(), Some("+1.0 s"));
        // Right-click again closes the menu.
        right_click(&mut app, t + 21.0);
        assert!(!app.menu);
    }

    #[test]
    fn a_fullscreen_video_hides_the_island_until_the_pointer_comes() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.report(Report::Media(Some(song(true))), 0.0);
        assert_eq!(app.presentation(), Compact);
        assert!(app.handle(Event::Fullscreen(true), 2.0));
        assert!(app.frame(4.0).opacity < 0.01, "music and all step aside");
        assert!(app.elements(4.0, &mut engine).is_empty());
        assert_eq!(app.frame_interval(4.0), None, "a hidden waveform doesn't wake the computer");

        // Pointing at the top brings it back; leaving hides it again.
        let (x, y) = centre(&app, 4.0);
        assert!(app.handle(Event::PointerMove { x, y }, 4.0));
        assert!(app.frame(5.0).opacity > 0.99 && !app.elements(5.0, &mut engine).is_empty());
        app.handle(Event::PointerLeave, 5.0);
        assert!(app.frame(7.0).opacity < 0.01);

        // A ringing alarm still shows; leaving fullscreen shows everything.
        app.report(
            Report::Alarm(Some(Alarm { id: 9, hour: 7, minute: 0, label: "Up".into(), days: 0, enabled: true })),
            7.0,
        );
        app.tick(7.0);
        assert!(app.frame(9.0).opacity > 0.99, "an alarm is never hidden");
        app.report(Report::Alarm(None), 9.0);
        app.tick(9.0);
        app.handle(Event::Fullscreen(false), 9.0);
        assert!(app.frame(11.0).opacity > 0.99);
    }

    #[test]
    fn the_island_can_sit_in_a_corner_or_at_the_bottom() {
        use islet_core::geometry::Placement;
        let mut engine = TextEngine::new();
        for (placement, check) in
            [(Placement::TopLeft, "left"), (Placement::TopRight, "right"), (Placement::Bottom, "bottom")]
        {
            let mut app = App::new(Demo::None, false);
            app.set_time(NOW, 0.0);
            app.set_placement(placement, 0.0);
            let idle = app.pill_rect(0.0);
            match check {
                "left" => assert!((idle.x - CORNER_MARGIN).abs() < 0.01, "{idle:?}"),
                "right" => assert!((idle.right() - (WINDOW.0 - CORNER_MARGIN)).abs() < 0.01, "{idle:?}"),
                _ => assert!((idle.bottom() - WINDOW.1).abs() < 0.01, "{idle:?}"),
            }
            // Opened, it keeps the same edge, and its buttons are where it is.
            click(&mut app, 1.0);
            let open = app.pill_rect(6.0);
            match check {
                "left" => assert!((open.x - CORNER_MARGIN).abs() < 0.01),
                "right" => assert!((open.right() - (WINDOW.0 - CORNER_MARGIN)).abs() < 0.01),
                _ => assert!((open.bottom() - WINDOW.1).abs() < 0.01 && open.y < idle.y, "it grows upward"),
            }
            assert!(texts(&app, 6.0, &mut engine).iter().any(|s| s == "14:05"), "the card draws: {placement:?}");
            let (x, y) = centre(&app, 6.0);
            assert!(app.input_region(6.0).contains(x, y));
            app.handle(Event::Key(Key::Escape), 7.0);
        }
    }

    #[test]
    fn listed_apps_make_the_island_step_aside() {
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.set_prefs(IslandPrefs { hide_with: vec!["Steam".into(), "PowerPoint".into()], ..IslandPrefs::default() });
        app.report(Report::Media(Some(song(true))), 0.0);
        app.handle(Event::FrontApp("firefox".into()), 1.0);
        assert!(app.frame(3.0).opacity > 0.99, "an app that isn't listed changes nothing");
        // A game launched through Steam ("steam.exe" on Windows) is in front: hidden.
        app.handle(Event::FrontApp("steam.exe".into()), 3.0);
        assert!(app.frame(5.0).opacity < 0.01);
        // Pointing at it still brings it back, as over fullscreen windows.
        let (x, y) = centre(&app, 5.0);
        app.handle(Event::PointerMove { x, y }, 5.0);
        assert!(app.frame(6.0).opacity > 0.99);
        app.handle(Event::PointerLeave, 6.0);
        // Back to another app: shown again.
        app.handle(Event::FrontApp("Code".into()), 7.0);
        assert!(app.frame(9.0).opacity > 0.99);
    }

    /// Lyrics, the back buttons and Control Centre for visual review:
    /// `ISLET_LYRICS_SHEET=/path/out.png cargo test -p islet lyrics_sheet`
    #[test]
    fn lyrics_sheet() {
        let Some(out) = std::env::var_os("ISLET_LYRICS_SHEET") else { return };
        use islet_core::activity::ArtImage;
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let (aw, ah) = (64u32, 64u32);
        let mut rgba = Vec::with_capacity((aw * ah * 4) as usize);
        for y in 0..ah {
            for x in 0..aw {
                rgba.extend_from_slice(&[(200 - x * 2) as u8, (60 + y * 2) as u8, 120, 255]);
            }
        }
        let art = ArtImage { width: aw, height: ah, rgba: Arc::new(rgba), dominant: [210, 90, 120] };
        let m = MediaInfo {
            art: Some(art),
            title: "Midnight Signals".into(),
            artist: "The Placeholders".into(),
            ..song(true)
        };
        let mut engine = TextEngine::new();
        let base = || {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.set_prefs(lyrics_on());
            a.report(Report::Media(Some(m.clone())), 0.0);
            a.report(Report::Volume(0.6, false), 0.0);
            let key = a.lyrics_wanted().unwrap().key();
            a.report(Report::Lyrics(key, Some(lyrics())), 0.0);
            a
        };
        // (app, time, cell height)
        let compact = base();
        let mut card = base();
        click(&mut card, 1.0);
        let mut home = base();
        click(&mut home, 1.0);
        let r = content::home_button(home.content_rect(home.pill_rect(4.0)));
        press(&mut home, r, 4.0);
        let mut list = base();
        click(&mut list, 1.0);
        let r = content::home_button(list.content_rect(list.pill_rect(4.0)));
        press(&mut list, r, 4.0);
        let cr = list.content_rect(list.pill_rect(8.0));
        press(&mut list, content::clock_chips(cr, ClockRow::default())[0].0, 8.0);
        let mut idle = App::new(Demo::None, false);
        idle.set_time(NOW, 0.0);
        let mut idle12 = App::new(Demo::None, false);
        idle12.set_clock_style(false);
        idle12.set_time(NOW, 0.0);
        let mut menu = base();
        let (mx, my) = centre(&menu, 1.0);
        menu.handle(Event::PointerDown { x: mx, y: my, button: Button::Secondary }, 1.0);
        let mut call = App::new(Demo::None, false);
        call.report(zoom_call(), 0.0);
        call.tick(4.0);
        let mut call_card = App::new(Demo::None, false);
        call_card.report(zoom_call(), 0.0);
        call_card.tick(4.0);
        click(&mut call_card, 5.0);
        let shots: Vec<(&App, f64, u32)> = vec![
            (&call, 754.0, 46),
            (&call_card, 754.0, 150),
            (&menu, 6.0, 250),
            (&idle, 1.0, 46),
            (&idle12, 1.0, 46),
            (&compact, 3.0, 46),
            (&compact, 5.1, 46), // sliding onto the next line
            (&compact, 7.5, 46),
            (&card, 6.0, 260),
            (&home, 9.0, 180),
            (&list, 12.0, 200),
        ];
        let cw = WINDOW.0 as u32;
        let total: u32 = shots.iter().map(|s| s.2).sum();
        let mut sheet = Pixmap::new(cw, total).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        let mut y = 0;
        for (a, t, h) in shots {
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            islet_render::draw(&mut cell, &a.frame(t), 1.0);
            let els = a.elements(t, &mut engine);
            let mask = islet_render::clip_mask(&a.frame(t), cw, WINDOW.1 as u32, 1.0);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, mask.as_ref());
            sheet.draw_pixmap(0, y as i32, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            y += h;
        }
        sheet.save_png(out).unwrap();
    }

    #[test]
    fn camera_and_microphone_dots() {
        use islet_core::activity::{Custom, Privacy};
        let mut engine = TextEngine::new();
        let dot = |els: &[Element]| {
            els.iter().find_map(|e| match e {
                Element::Bar { w, h, color, .. }
                    if (*w - PRIVACY_DOT).abs() < 0.01 && (*h - PRIVACY_DOT).abs() < 0.01 =>
                {
                    Some(*color)
                }
                _ => None,
            })
        };
        let mut app = App::new(Demo::None, false);
        // The dots on their own (with calls on, a call shows the microphone).
        app.set_prefs(IslandPrefs { calls: false, idle_clock: false, ..IslandPrefs::default() });
        assert!(!app.has_content(0.0));
        let mic = Privacy { camera: None, mic: Some(vec!["Zoom".into()]) };
        assert!(app.report(Report::Privacy(mic), 0.0));
        assert_eq!(app.presentation(), Idle, "a dot never opens the island");
        assert!(app.has_content(0.0));
        assert_eq!(dot(&app.elements(0.0, &mut engine)), Some(content::ORANGE));
        assert!(app.accessibility(0.0).label.ends_with("Microphone in use by Zoom"));
        // The camera wins the colour; a compact activity makes room for it.
        let both = Privacy { camera: Some(vec![]), mic: Some(vec!["Zoom".into()]) };
        app.report(Report::Privacy(both), 1.0);
        let job = Custom {
            id: "b".into(),
            title: "Build".into(),
            subtitle: String::new(),
            progress: Some(0.5),
            color: None,
            open: None,
            image: None,
        };
        app.report(Report::Custom(job), 1.0);
        assert_eq!(app.presentation(), Compact);
        let w = app.pill_rect(5.0).w;
        assert!((w - (content::COMPACT_BATTERY_W + PRIVACY_W)).abs() < 0.5, "{w}");
        assert_eq!(dot(&app.elements(5.0, &mut engine)), Some(content::GREEN));
        // Opening the card hides the dot.
        click(&mut app, 5.0);
        assert_eq!(dot(&app.elements(10.0, &mut engine)), None);
        app.handle(Event::Key(Key::Escape), 10.0);
        app.report(Report::Privacy(Privacy::default()), 10.0);
        assert!((app.pill_rect(15.0).w - content::COMPACT_BATTERY_W).abs() < 0.5);
        // Switched off in Settings: no dot even while the mic is in use.
        app.set_prefs(IslandPrefs { privacy_dots: false, ..Default::default() });
        app.report(Report::Privacy(Privacy { camera: None, mic: Some(vec![]) }), 16.0);
        assert_eq!(dot(&app.elements(20.0, &mut engine)), None);
        assert_eq!(dot(&app.elements(15.0, &mut engine)), None);
    }

    #[test]
    fn the_launcher_and_note_shortcuts_open_their_boxes() {
        let mut app = App::new(Demo::None, false);
        assert!(!app.handle(Event::Hotkey(crate::platform::HOTKEY_LAUNCHER), 0.0), "the island itself stays put");
        assert_eq!(app.take_ui_actions(), [UiAction::Launcher]);
        app.handle(Event::Hotkey(crate::platform::HOTKEY_NOTE), 1.0);
        assert_eq!(app.take_ui_actions(), [UiAction::QuickNote]);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn shortcut_opens_and_closes() {
        let mut app = App::new(Demo::None, false);
        assert!(app.handle(Event::Hotkey(0), 0.0));
        assert_eq!(app.presentation(), Expanded);
        app.handle(Event::Hotkey(0), 5.0);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn hover_peeks_and_leaving_restores_idle() {
        let mut app = App::new(Demo::None, false);
        let (x, y) = centre(&app, 0.0);
        app.handle(Event::PointerMove { x, y }, 0.0);
        assert_eq!(app.presentation(), Idle, "passing over doesn't open it");
        assert!((app.next_timer(0.0).unwrap() - HOVER_DELAY).abs() < 1e-9, "it wakes to check");
        assert!(app.tick(HOVER_DELAY));
        assert_eq!(app.presentation(), Peek, "resting on it does");
        assert!(app.handle(Event::PointerLeave, 1.0));
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn passing_over_the_island_doesnt_open_it() {
        let mut app = App::new(Demo::None, false);
        let (x, y) = centre(&app, 0.0);
        // The pointer crosses the island on its way somewhere else…
        app.handle(Event::PointerMove { x, y }, 0.0);
        app.handle(Event::PointerLeave, 0.1);
        app.tick(1.0);
        assert_eq!(app.presentation(), Idle);
        // …and comes back and goes again, quickly, over and over.
        for i in 0..5 {
            let t = 2.0 + f64::from(i) * 0.3;
            app.handle(Event::PointerMove { x, y }, t);
            app.handle(Event::PointerLeave, t + 0.2);
            app.tick(t + 0.29);
            assert_eq!(app.presentation(), Idle, "pass {i}");
        }
    }

    #[test]
    fn click_expands_and_click_again_collapses() {
        let mut app = App::new(Demo::None, false);
        click(&mut app, 0.0);
        assert_eq!(app.presentation(), Expanded);
        assert!(app.animating(0.1));
        assert!(!app.animating(5.0));
        assert!((app.pill_rect(5.0).w - 372.0).abs() < 0.01);
        click(&mut app, 5.0);
        assert_ne!(app.presentation(), Expanded);
    }

    #[test]
    fn holding_opens_large_without_a_click_on_release() {
        let mut app = App::new(Demo::None, false);
        let (x, y) = centre(&app, 0.0);
        app.handle(Event::PointerMove { x, y }, 0.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, 0.0);
        app.tick(HOVER_DELAY);
        assert_eq!(app.presentation(), Idle, "a press in progress doesn't peek");
        let wait = app.next_timer(HOVER_DELAY).unwrap();
        assert!((wait - (LONG_PRESS_SECS - HOVER_DELAY)).abs() < 1e-9, "the long press is next: {wait}");
        assert!(app.tick(LONG_PRESS_SECS));
        assert_eq!(app.presentation(), Large);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, 0.6);
        assert_eq!(app.presentation(), Large, "release after a long press is not a click");
    }

    #[test]
    fn open_island_auto_collapses_after_pointer_leaves() {
        let mut app = App::new(Demo::None, false);
        let (x, y) = centre(&app, 0.0);
        app.handle(Event::PointerMove { x, y }, 0.0);
        click(&mut app, 0.0);
        app.handle(Event::PointerMove { x: 1.0, y: 250.0 }, 3.0);
        assert!(!app.tick(5.0));
        assert!(app.tick(3.0 + AUTO_COLLAPSE_SECS));
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn escape_collapses_and_right_click_opens_the_menu() {
        let mut app = App::new(Demo::None, false);
        click(&mut app, 0.0);
        app.handle(Event::Key(Key::Escape), 1.0);
        assert_eq!(app.presentation(), Idle);
        let (x, y) = centre(&app, 6.0);
        app.handle(Event::PointerDown { x, y, button: Button::Secondary }, 6.0);
        assert!(!app.wants_quit(), "right-click no longer quits by accident");
        assert_eq!(app.presentation(), Expanded);
        let mut engine = TextEngine::new();
        let shown = texts(&app, 10.0, &mut engine);
        assert!(shown.iter().any(|s| s == "Quit Islet") && shown.iter().any(|s| s == "Islet Settings"), "{shown:?}");
        // "Quit Islet" quits.
        let rows = content::menu_rows(app.content_rect(app.pill_rect(10.0)), app.menu_items(10.0).len());
        press(&mut app, *rows.last().unwrap(), 10.0);
        assert!(app.wants_quit());
    }

    #[test]
    fn clicks_outside_the_island_are_ignored() {
        let mut app = App::new(Demo::None, false);
        app.handle(Event::PointerDown { x: 1.0, y: 250.0, button: Button::Primary }, 0.0);
        app.handle(Event::PointerUp { x: 1.0, y: 250.0, button: Button::Primary }, 0.1);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn playing_music_shows_compact_and_animates_the_waveform() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        assert!(app.report(Report::Media(Some(song(true))), 0.0));
        assert_eq!(app.presentation(), Compact);
        assert!((app.pill_rect(5.0).w - content::COMPACT_MEDIA_W).abs() < 0.01);
        let els = app.elements(5.0, &mut engine);
        assert!(els.iter().any(|e| matches!(e, Element::Art { .. })), "album art on the left");
        assert_eq!(els.iter().filter(|e| matches!(e, Element::Bar { .. })).count(), 4, "waveform on the right");
        assert_eq!(app.frame_interval(5.0), Some(FRAME), "the waveform moves at 60 fps");
        app.set_low_end(true);
        assert_eq!(app.frame_interval(5.0), Some(WAVE_FRAME), "30 on a low-end computer");
        app.set_low_end(false);

        app.report(Report::Media(Some(song(false))), 6.0);
        assert_eq!(app.frame_interval(6.5), None, "paused: nothing moves, no frames");
        app.tick(6.0 + 15.0);
        assert_eq!(app.presentation(), Idle, "a paused session leaves after the linger");
    }

    #[test]
    fn expanded_player_sends_commands_and_seeks_by_scrubbing() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.report(Report::Media(Some(song(true))), 0.0);
        click(&mut app, 1.0);
        assert_eq!(app.presentation(), Expanded);
        let t = 4.0;
        assert!((app.pill_rect(t).h - MEDIA_H - content::CARD_HEADER_H).abs() < 0.01);
        assert!(texts(&app, t, &mut engine).contains(&"Song".to_string()));

        let controls = content::media_controls(app.card_rect(t), false);
        let (play, _) = controls.iter().find(|(_, c)| *c == Control::PlayPause).unwrap();
        let (px, py) = (play.x + play.w / 2.0, play.y + play.h / 2.0);
        app.handle(Event::PointerDown { x: px, y: py, button: Button::Primary }, t);
        app.handle(Event::PointerUp { x: px, y: py, button: Button::Primary }, t + 0.05);
        assert_eq!(app.take_commands(), [MediaCommand::PlayPause]);
        assert_eq!(app.presentation(), Expanded, "pressing a control does not collapse the card");

        let (bar, _) = controls.iter().find(|(_, c)| *c == Control::Scrub).unwrap();
        let y = bar.y + bar.h / 2.0;
        app.handle(Event::PointerDown { x: bar.x, y, button: Button::Primary }, t);
        app.handle(Event::PointerMove { x: bar.x + bar.w / 2.0, y }, t + 0.1);
        app.handle(Event::PointerUp { x: bar.x + bar.w / 2.0, y, button: Button::Primary }, t + 0.2);
        match app.take_commands()[..] {
            [MediaCommand::SeekTo(s)] => assert!((s - 90.0).abs() < 0.5, "seek to the middle: {s}"),
            ref other => panic!("expected a seek, got {other:?}"),
        }
    }

    #[test]
    fn connecting_a_device_peeks_wide_then_hands_back_to_music() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.report(Report::Media(Some(song(true))), 0.0);
        app.report(Report::DeviceConnected(buds()), 2.0);
        // Battery peek + media = two live activities: Minimal (pill + bubble).
        assert_eq!(app.presentation(), Minimal);
        assert!(app.frame(5.0).bubble.is_some());
        assert!(
            app.elements(5.0, &mut engine).iter().any(|e| matches!(e, Element::Ring { .. })),
            "battery ring in the bubble"
        );
        app.tick(2.0 + PEEK_CONNECTED);
        assert_eq!(app.presentation(), Compact, "the peek ends, music stays");

        // With nothing else live, a connect peek is the wide compact pill.
        let mut solo = App::new(Demo::None, false);
        solo.report(Report::DeviceConnected(buds()), 0.0);
        assert_eq!(solo.presentation(), Compact);
        assert!((solo.pill_rect(3.0).w - content::COMPACT_BATTERY_W).abs() < 0.01);
        assert_eq!(texts(&solo, 3.0, &mut engine), ["Earbuds", "87%"]);
    }

    #[test]
    fn scrolling_switches_between_live_activities() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.report(Report::Media(Some(song(true))), 0.0);
        app.report(Report::DeviceConnected(buds()), 0.0);
        let (x, y) = centre(&app, 0.5);
        app.handle(Event::PointerMove { x, y }, 0.5);
        let ring_in_bubble = |app: &App, t, engine: &mut TextEngine| {
            app.elements(t, engine).iter().any(|e| matches!(e, Element::Ring { .. }))
        };
        assert!(ring_in_bubble(&app, 1.0, &mut engine), "battery peek in the bubble");
        assert!(!app.handle(Event::Scroll { dx: 0.0, dy: 0.4 }, 1.0), "a small scroll accumulates");
        assert!(app.handle(Event::Scroll { dx: 0.0, dy: 0.7 }, 1.1), "a full step switches");
        assert!(!app.handle(Event::Scroll { dx: 0.0, dy: 3.0 }, 1.2), "one switch per gesture");
        let first_art =
            app.elements(1.5, &mut engine).iter().any(|e| matches!(e, Element::Art { size, .. } if *size == 25.0));
        assert!(first_art, "music art still shown after switching");
    }

    #[test]
    fn navigation_takes_priority_and_its_buttons_act() {
        use islet_core::nav::{RouteInfo, TravelMode, Trip};
        let mut app = App::new(Demo::None, false);
        let trip = Trip {
            label: "Work".into(),
            destination: "Kampala Road".into(),
            origin: "Ntinda".into(),
            mode: TravelMode::Drive,
            place_id: None,
        };
        let route =
            RouteInfo { duration: 900.0, free_flow: 900.0, distance_m: 5000.0, first_step: None, maneuver: None };
        app.report(Report::Media(Some(song(true))), 0.0);
        app.report(Report::Navigation(Some(NavInfo { trip, route: Some(route), error: None, phone: None })), 0.0);
        assert_eq!(app.presentation(), Minimal, "navigation and music together");
        click(&mut app, 1.0);
        assert!(app.nav_card_open(5.0), "the open card is navigation, not music");
        let (waze, _) = content::nav_controls(app.card_rect(5.0))[1];
        let (x, y) = (waze.x + waze.w / 2.0, waze.y + waze.h / 2.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, 5.0);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, 5.1);
        assert_eq!(app.take_nav_actions(), [NavControl::Waze]);
        assert_eq!(app.presentation(), Expanded, "a button press doesn't collapse the card");
        app.report(Report::Navigation(None), 6.0);
        assert!(!app.nav_card_open(6.0));
    }

    fn phone_directions() -> islet_core::activity::PhoneDirections {
        islet_core::activity::PhoneDirections {
            next: "250 m".into(),
            detail: "Turn left onto Kampala Road".into(),
            app: "Maps".into(),
            phone: "Galaxy S24".into(),
        }
    }

    #[test]
    fn the_phones_directions_show_on_the_island_and_open_without_buttons() {
        use islet_core::nav::Trip;
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        let trip = Trip { label: "Work".into(), destination: "Kampala Road".into(), ..Default::default() };
        app.report(
            Report::Navigation(Some(NavInfo { trip: trip.clone(), route: None, error: None, phone: None })),
            0.0,
        );
        app.report(Report::PhoneNav(Some(phone_directions())), 0.0);
        app.tick(1.0);
        assert_eq!(app.presentation(), Compact);
        let words = texts(&app, 1.0, &mut engine);
        assert!(words.iter().any(|w| w == "250 m"), "the next step at the side: {words:?}");
        let turn =
            app.elements(1.0, &mut engine).iter().any(|e| matches!(e, Element::Icon { icon: Icon::Turn(-90), .. }));
        assert!(turn, "a left-turn arrow");
        assert_eq!(app.nav_trip(), Some(&trip), "the computer's own trip is still refreshed");
        assert!(app.accessibility(1.0).label.contains("Galaxy S24"));

        click(&mut app, 1.0);
        assert!(app.nav_card_open(5.0));
        let words = texts(&app, 5.0, &mut engine);
        for want in ["250 m", "Turn left onto Kampala Road", "Maps on Galaxy S24"] {
            assert!(words.iter().any(|w| w == want), "{want} in {words:?}");
        }
        assert!(!words.iter().any(|w| w == "Waze"), "no hand-off buttons: the phone runs them");
        // Where the buttons would be, a press does nothing.
        let waze = content::nav_controls(app.card_rect(5.0))[1].0;
        press(&mut app, waze, 5.0);
        assert!(app.take_nav_actions().is_empty());

        // The phone stops navigating: the computer's own trip is back.
        app.report(Report::PhoneNav(None), 6.0);
        let words = texts(&app, 6.5, &mut engine);
        assert_eq!(words, ["…"], "its route being looked up");
    }

    /// The phone's directions on the laptop island, for visual review:
    /// `ISLET_PHONE_NAV_SHEET=/path/out.png cargo test -p islet phone_nav_sheet`
    #[test]
    fn phone_nav_sheet() {
        let Some(out) = std::env::var_os("ISLET_PHONE_NAV_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let (cw, ch) = (WINDOW.0 as u32, [70u32, 230]);
        let mut sheet = Pixmap::new(cw, ch[0] + ch[1]).unwrap();
        sheet.fill(Color::from_rgba8(60, 62, 72, 255));
        let mut y = 0;
        for (i, open) in [false, true].into_iter().enumerate() {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.report(Report::PhoneNav(Some(phone_directions())), 0.0);
            a.tick(1.0);
            if open {
                click(&mut a, 1.0);
            }
            let t = 5.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(0, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            y += ch[i] as i32;
        }
        sheet.save_png(out).unwrap();
    }

    fn press(app: &mut App, r: Rect, t: f64) {
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, t);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, t + 0.05);
    }

    fn bell_shown(app: &App, t: f64, engine: &mut TextEngine) -> bool {
        app.elements(t, engine)
            .iter()
            .any(|e| matches!(e, Element::Icon { icon: islet_render::elements::Icon::Bell(_), .. }))
    }

    #[test]
    fn a_ringing_alarm_opens_the_island_and_shows_a_bell() {
        let mut app = App::new(Demo::None, false);
        app.set_prefs(IslandPrefs { idle_clock: false, ..IslandPrefs::default() });
        let mut engine = TextEngine::new();
        let alarm = Alarm { id: 1, hour: 14, minute: 6, label: "Tea".into(), days: 0, enabled: true };
        app.set_alarms(vec![alarm]);
        app.set_time(NOW, 0.0);
        assert!((app.next_timer(0.0).unwrap() - 18.05).abs() < 1e-9, "checks at the next minute");
        let ring = LocalTime { minute: 6, second: 0, ..NOW };
        assert!(app.set_time(ring, 18.0));
        assert_eq!(app.take_alarm_out(), [AlarmOut::Disable(1), AlarmOut::Sound(true)]);
        assert_eq!(app.presentation(), Expanded, "the alarm opens the island");
        assert!(texts(&app, 22.0, &mut engine).iter().any(|s| s == "Tea"));
        assert!(bell_shown(&app, 22.0, &mut engine));
        assert_eq!(app.frame_interval(22.0), Some(FRAME), "the bell swings");

        // Collapsed, the compact pill keeps the bell at its right end.
        app.handle(Event::Key(Key::Escape), 23.0);
        assert_eq!(app.presentation(), Compact);
        let pill = app.pill_rect(27.0);
        let bell_x = app.elements(27.0, &mut engine).iter().find_map(|e| match e {
            Element::Icon { icon: islet_render::elements::Icon::Bell(_), x, .. } => Some(*x as f64),
            _ => None,
        });
        assert!(bell_x.is_some_and(|x| x > pill.x + pill.w * 0.7), "bell on the right");

        // Open the card again and press Snooze.
        click(&mut app, 28.0);
        let (snooze, _) = content::alarm_controls(app.content_rect(app.pill_rect(32.0)))[0];
        press(&mut app, snooze, 32.0);
        assert_eq!(app.take_alarm_out(), [AlarmOut::Sound(false)]);
        assert!(!bell_shown(&app, 36.0, &mut engine));
        assert_eq!(app.presentation(), Idle, "nothing else live: the island closes");

        // Nine minutes later it rings again; Stop ends it for good.
        app.set_time(LocalTime { minute: 15, second: 0, ..NOW }, 600.0);
        assert_eq!(app.take_alarm_out(), [AlarmOut::Sound(true)]);
        let (_, stop) = content::alarm_controls(app.content_rect(app.pill_rect(605.0)))[1];
        assert_eq!(stop, AlarmControl::Stop);
        let (stop_rect, _) = content::alarm_controls(app.content_rect(app.pill_rect(605.0)))[1];
        press(&mut app, stop_rect, 605.0);
        assert_eq!(app.take_alarm_out(), [AlarmOut::Sound(false)]);
        assert_eq!(app.next_timer(610.0), None, "the one-time alarm is done: zero wakeups");
    }

    fn wifi(current: Option<&str>) -> islet_core::connectivity::WifiState {
        use islet_core::connectivity::{WifiNetwork, WifiState};
        let net = |ssid: &str, known: bool| WifiNetwork {
            ssid: ssid.into(),
            strength: 80,
            secure: true,
            known,
            active: current == Some(ssid),
        };
        WifiState {
            available: true,
            enabled: true,
            current: current.map(String::from),
            networks: vec![net("Home", true), net("Cafe", false)],
            note: None,
        }
    }

    #[test]
    fn wifi_and_bluetooth_chips_are_blue_only_while_switched_on() {
        use islet_core::connectivity::{BtState, ConnUpdate};
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        let chip_colours = |app: &App, engine: &mut TextEngine| -> Vec<[u8; 3]> {
            let cr = app.content_rect(app.pill_rect(5.0));
            let chips = content::clock_chips(cr, app.clock_row());
            let els = app.elements(5.0, engine);
            chips
                .iter()
                .filter(|(_, p)| matches!(p, Panel::Wifi | Panel::Bluetooth))
                .map(|(r, _)| {
                    els.iter()
                        .find_map(|e| match e {
                            Element::Bar { x, y, color, .. }
                                if (f64::from(*x) - r.x).abs() < 1.0 && (f64::from(*y) - r.y).abs() < 1.0 =>
                            {
                                Some(*color)
                            }
                            _ => None,
                        })
                        .unwrap()
                })
                .collect()
        };
        let names = |app: &App| -> Vec<String> {
            app.accessibility(5.0)
                .buttons
                .into_iter()
                .map(|(n, _)| n)
                .filter(|n| n.starts_with("Wi-Fi") || n.starts_with("Bluetooth"))
                .collect()
        };
        // Both on, nothing connected: blue anyway.
        app.report(Report::Connectivity(ConnUpdate::Wifi(wifi(None))), 0.5);
        let on = BtState { available: true, powered: true, ..BtState::default() };
        app.report(Report::Connectivity(ConnUpdate::Bluetooth(on.clone())), 0.5);
        assert_eq!(chip_colours(&app, &mut engine), [content::accent(), content::accent()]);
        assert_eq!(names(&app), ["Wi-Fi, on", "Bluetooth, on"]);
        // Switched off, though the system still names the network: grey.
        let mut off = wifi(Some("Home"));
        off.enabled = false;
        app.report(Report::Connectivity(ConnUpdate::Wifi(off)), 1.0);
        app.report(Report::Connectivity(ConnUpdate::Bluetooth(BtState { powered: false, ..on })), 1.0);
        assert_eq!(chip_colours(&app, &mut engine), [content::WHITE, content::WHITE]);
        assert_eq!(names(&app), ["Wi-Fi, off", "Bluetooth, off"]);
        assert!(!texts(&app, 5.0, &mut engine).iter().any(|s| s == "Home"), "no stale network name");
    }

    #[test]
    fn wifi_and_bluetooth_lists_open_from_the_clock_card() {
        use islet_core::connectivity::{BtDevice, BtState, ConnUpdate};
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        assert_eq!(app.take_conn_commands(), [ConnCommand::Status], "opening the clock asks for the current network");
        app.report(Report::Connectivity(ConnUpdate::Wifi(wifi(Some("Home")))), 0.5);
        let mut engine = TextEngine::new();
        assert!(texts(&app, 5.0, &mut engine).iter().any(|s| s == "Home"), "the Wi-Fi button names the network");

        // Open the Wi-Fi list.
        let cr = app.content_rect(app.pill_rect(5.0));
        press(&mut app, content::clock_chips(cr, ClockRow::default())[0].0, 5.0);
        assert_eq!(app.take_conn_commands(), [ConnCommand::ScanWifi]);
        let rows = content::list_rows(app.content_rect(app.pill_rect(9.0)), 2);
        assert!(texts(&app, 9.0, &mut engine).iter().any(|s| s == "Cafe"));

        // The header switch turns Wi-Fi off (and says so to screen readers).
        assert!(app.accessibility(9.0).buttons.iter().any(|(n, _)| n == "Turn Wi-Fi off"));
        let switch = content::power_switch(app.content_rect(app.pill_rect(9.0)));
        press(&mut app, switch, 9.0);
        assert_eq!(app.take_conn_commands(), [ConnCommand::SetPower(Radio::Wifi, false)]);

        // Tap a new secured network: the backend says it needs a password.
        press(&mut app, rows[1], 9.0);
        assert_eq!(app.take_conn_commands(), [ConnCommand::ConnectWifi { ssid: "Cafe".into(), password: None }]);
        app.report(
            Report::Connectivity(ConnUpdate::Failed {
                message: "Cafe needs a password".into(),
                needs_password: Some("Cafe".into()),
            }),
            9.5,
        );
        let cr = app.content_rect(app.pill_rect(13.0));
        press(&mut app, content::list_footer(cr, 2), 13.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Settings("wifi:Cafe".into())]);
        assert_eq!(app.presentation(), Expanded, "list taps don't close the island");

        // Back to the clock, then Bluetooth on a system that can't connect from apps.
        press(&mut app, content::list_header(cr), 14.0);
        app.report(
            Report::Connectivity(ConnUpdate::Bluetooth(BtState {
                available: true,
                powered: true,
                devices: vec![BtDevice {
                    id: "b".into(),
                    name: "Buds".into(),
                    kind: DeviceKind::Earbuds,
                    connected: false,
                }],
                can_connect: false,
                note: Some("Windows connects Bluetooth devices in its own settings".into()),
            })),
            14.0,
        );
        let cr = app.content_rect(app.pill_rect(18.0));
        press(&mut app, content::clock_chips(cr, ClockRow::default())[1].0, 18.0);
        assert_eq!(app.take_conn_commands(), [ConnCommand::ListBluetooth]);
        let rows = content::list_rows(app.content_rect(app.pill_rect(22.0)), 1);
        press(&mut app, rows[0], 22.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Url("ms-settings:bluetooth".into())]);

        // Closing the island forgets the list.
        app.handle(Event::Key(Key::Escape), 23.0);
        click(&mut app, 30.0);
        assert!(!texts(&app, 35.0, &mut engine).iter().any(|s| s == "Buds"), "back on the clock card");
    }

    #[test]
    fn timer_counts_down_rings_and_repeats() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        app.timer_command(TimerCommand::Start { secs: 90.0, label: "Tea".into() }, 0.0);
        app.tick(0.0);
        assert_eq!(app.presentation(), Compact);
        assert!(texts(&app, 5.0, &mut engine).iter().any(|s| s == "1:25"), "{:?}", texts(&app, 5.0, &mut engine));
        let wake = app.next_timer(5.2).unwrap();
        assert!(wake > 0.0 && wake <= 1.0, "wakes for the next second: {wake}");

        // Paused: no wakeups for it.
        app.timer_command(TimerCommand::Pause, 10.0);
        assert!(app.next_timer(12.0).is_none_or(|w| w > 5.0));
        app.timer_command(TimerCommand::Resume, 20.0);

        // It finishes (80 s left after the pause) and rings with Repeat.
        app.tick(100.0);
        assert_eq!(app.take_alarm_out(), [AlarmOut::Sound(true)]);
        assert_eq!(app.presentation(), Expanded);
        assert!(texts(&app, 104.0, &mut engine).iter().any(|s| s == "Repeat"));
        let (repeat, _) = content::alarm_controls(app.content_rect(app.pill_rect(104.0)))[0];
        press(&mut app, repeat, 104.0);
        assert_eq!(app.take_alarm_out(), [AlarmOut::Sound(false)]);
        assert!(app.timer.as_ref().is_some_and(|tm| tm.remaining(105.0) > 88.0), "Repeat starts it again");
    }

    #[test]
    fn stopwatch_starts_from_control_centre() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        let cr = app.content_rect(app.pill_rect(5.0));
        assert!(!content::clock_chips(cr, app.clock_row()).iter().any(|(_, p)| *p == Panel::Stopwatch), "off at first");
        app.set_prefs(IslandPrefs { card_shown: vec!["stopwatch".into()], ..IslandPrefs::default() });
        let cr = app.content_rect(app.pill_rect(5.0));
        let chips = content::clock_chips(cr, app.clock_row());
        let (button, _) = *chips.iter().find(|(_, p)| *p == Panel::Stopwatch).expect("a stopwatch button");
        press(&mut app, button, 5.0);
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.contains(&"0:00.0".to_string()) && shown.contains(&"Start".to_string()), "{shown:?}");

        // Start: it becomes a live activity, ticking in tenths on its card.
        let [(lap, _), (start, _)] = content::stopwatch_controls(app.card_rect(9.0));
        press(&mut app, start, 9.0);
        assert!(app.stopwatch.as_ref().is_some_and(Stopwatch::running));
        assert!(matches!(app.live(9.5).first(), Some(Live::Stopwatch(_))));
        let wake = app.next_timer(10.33).unwrap();
        assert!(wake > 0.0 && wake <= 0.1 + 1e-9, "tenths while the card is open: {wake}");
        assert!(texts(&app, 10.5, &mut engine).iter().any(|s| s == "0:01.4"), "{:?}", texts(&app, 10.5, &mut engine));

        // Lap, then pause: Lap turns into Reset.
        let [(lap2, _), (pause, _)] = content::stopwatch_controls(app.card_rect(12.0));
        assert_eq!(lap, lap2);
        press(&mut app, lap2, 12.0);
        assert_eq!(app.stopwatch.as_ref().unwrap().lap_count(), 1);
        press(&mut app, pause, 14.0);
        assert!(!app.stopwatch.as_ref().unwrap().running());
        assert!(texts(&app, 15.0, &mut engine).iter().any(|s| s == "Reset"));
        assert!(app.next_timer(15.0).is_none_or(|w| w > 1.0), "paused: no ticking");

        // Closed: the pill shows whole seconds.
        app.handle(Event::Key(Key::Escape), 16.0);
        app.tick(20.0);
        assert_eq!(app.presentation(), Compact);
        assert!(texts(&app, 20.0, &mut engine).iter().any(|s| s == "0:05"), "{:?}", texts(&app, 20.0, &mut engine));
        app.stopwatch_command(StopwatchCommand::Reset, 21.0);
        app.tick(21.0);
        assert!(app.live(21.0).is_empty());
    }

    fn quick_button(app: &App, t: f64, q: content::Quick) -> Rect {
        let cr = app.content_rect(app.pill_rect(t));
        content::quick_row(cr, app.clock_row()).into_iter().find(|(_, b)| *b == q).unwrap().0
    }

    fn press_quick(app: &mut App, t: f64, q: content::Quick) {
        let r = quick_button(app, t, q);
        press(app, r, t);
    }

    #[test]
    fn quick_timer_starts_from_the_clock_card() {
        use content::Quick;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        // 5 → 10 → 15 minutes, back to 10, and it stops at the ends.
        let plus = quick_button(&app, 5.0, Quick::Step(1));
        press(&mut app, plus, 5.0);
        press(&mut app, plus, 5.2);
        press_quick(&mut app, 5.4, Quick::Step(-1));
        assert!(texts(&app, 6.0, &mut engine).contains(&"10 min".to_string()));
        assert_eq!(app.presentation(), Expanded, "stepping doesn't close the island");
        for i in 0..20 {
            press_quick(&mut app, 6.0 + f64::from(i) * 0.1, Quick::Step(-1));
        }
        assert!(texts(&app, 9.0, &mut engine).contains(&"1 min".to_string()));
        assert!(app.accessibility(9.0).buttons.iter().any(|(n, _)| n == "Start a 1-minute timer"));

        press_quick(&mut app, 9.0, Quick::Start);
        assert!(app.timer.as_ref().is_some_and(|tm| (tm.remaining(9.1) - 60.0).abs() < 1.0));
        assert!(texts(&app, 13.0, &mut engine).iter().any(|s| s == "Pause"), "the island shows the timer's card");
    }

    #[test]
    fn screenshot_and_lock_close_the_island_first() {
        use content::Quick;
        for (button, action) in [(Quick::Screenshot, UiAction::Screenshot), (Quick::Lock, UiAction::Lock)] {
            let mut app = App::new(Demo::None, false);
            app.set_time(NOW, 0.0);
            click(&mut app, 0.0);
            press_quick(&mut app, 5.0, button);
            assert_eq!(app.take_ui_actions(), [action]);
            assert_eq!(app.presentation(), Idle, "out of the picture");
        }
    }

    #[test]
    fn calendar_card_shows_months_and_events() {
        use content::Quick;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        // 4 November 2026, 14:05 UTC.
        app.set_wall(1_793_801_100.0, 0, 0.0);
        let at = |d: i64, h: i64| 1_793_750_400 + (d - 4) * 86_400 + h * 3600;
        app.report(
            Report::Calendar(Some(vec![
                islet_core::calendar::CalEvent {
                    summary: "Dentist".into(),
                    start: at(4, 16),
                    end: at(4, 17),
                    all_day: false,
                    location: None,
                    link: None,
                },
                islet_core::calendar::CalEvent {
                    summary: "Trip".into(),
                    start: at(20, 0),
                    end: at(22, 0),
                    all_day: true,
                    location: None,
                    link: None,
                },
            ])),
            0.0,
        );
        click(&mut app, 0.0);
        press_quick(&mut app, 5.0, Quick::Calendar);
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.contains(&"November 2026".to_string()), "{shown:?}");
        assert!(shown.contains(&"30".to_string()) && !shown.contains(&"31".to_string()), "30 days: {shown:?}");
        assert!(shown.contains(&"Today · 16:00".to_string()) && shown.contains(&"Dentist".to_string()), "{shown:?}");
        assert!(shown.contains(&"20 Nov".to_string()) && shown.contains(&"Trip".to_string()), "{shown:?}");
        assert!((app.pill_rect(9.0).h - content::CALENDAR_H).abs() < 0.5);

        // › twice: January 2027 (31 days); ‹ goes back; the header returns to Control Centre.
        let cr = app.content_rect(app.pill_rect(9.0));
        let [(prev, _), (next, _)] = content::calendar_arrows(cr);
        press(&mut app, next, 9.0);
        press(&mut app, next, 9.2);
        let shown = texts(&app, 9.5, &mut engine);
        assert!(shown.contains(&"January 2027".to_string()) && shown.contains(&"31".to_string()), "{shown:?}");
        press(&mut app, prev, 9.6);
        assert!(texts(&app, 9.8, &mut engine).contains(&"December 2026".to_string()));
        press(&mut app, content::back_button(cr), 10.0);
        assert!(texts(&app, 14.0, &mut engine).contains(&"Timer".to_string()), "back on the clock card");
    }

    #[test]
    fn clock_card_names_the_next_alarm() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        app.set_alarms(vec![Alarm { id: 1, hour: 7, minute: 30, label: "Up".into(), days: 0, enabled: true }]);
        click(&mut app, 0.0);
        let shown = texts(&app, 5.0, &mut engine);
        // 14:05 → 07:30 tomorrow is 17 h 25 min away.
        assert!(shown.contains(&"07:30 · in 17 h 25 min".to_string()), "{shown:?}");
        assert!(shown.contains(&"Wed 4 Nov".to_string()), "the date shortens to make room: {shown:?}");
        assert_eq!(content::until_label(45), "in 45 min");
        assert_eq!(content::until_label(120), "in 2 h");
        assert_eq!(content::until_label(30 * 60), "tomorrow");
        assert_eq!(content::until_label(3 * 1440 + 5), "in 3 days");
    }

    #[test]
    fn labels_are_never_cut_short_on_a_crowded_clock_card() {
        let mut engine = TextEngine::new();
        // The fullest row: a shelf, clipboard history, stopwatch and to-do.
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        let mut p = app.prefs().clone();
        p.clipboard = true;
        p.card_shown = vec!["todo".into(), "stopwatch".into()];
        app.set_prefs(p);
        app.set_shelf(vec![islet_core::shelf::ShelfItem { path: "/tmp/a.pdf".into(), dir: false }]);
        click(&mut app, 0.0);
        let shown = texts(&app, 5.0, &mut engine);
        assert!(!shown.iter().any(|s| s.contains('…')), "nothing is shortened: {shown:?}");
        let cr = app.content_rect(app.pill_rect(5.0));
        let chips = content::clock_chips(cr, app.clock_row());
        assert!(chips.iter().any(|(r, p)| *p == Panel::Shelf && r.w < 40.0), "the shelf is a round button");
        assert!(chips.windows(2).all(|w| w[0].0.right() <= w[1].0.x + 0.01), "no chip overlaps the next");

        // The lists' footers fit their line whatever they say.
        use islet_render::text::TextStyle;
        let wide = content::list_footer(cr, 3).w as f32;
        let button = TextStyle { size: 13.0, weight: 600, ..TextStyle::default() };
        let note = TextStyle { size: 12.5, ..TextStyle::default() };
        let (shelf_line, _) = content::shelf_footer(3, false).unwrap();
        assert!(engine.measure(&shelf_line, &note) <= wide, "{shelf_line}");
        let c = islet_core::connectivity::Connectivity {
            failure: Some(("needs a password".into(), Some("A very long network name indeed 5G".into()))),
            ..Default::default()
        };
        let (wifi_line, is_button) = content::wifi_footer(&c).unwrap();
        assert!(is_button && engine.measure(&wifi_line, &button) <= wide - 20.0, "{wifi_line}");
    }

    #[test]
    fn clock_card_buttons_can_be_switched_off() {
        use content::Quick;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        let full = app.pill_rect(5.0).h;

        // Without the timer and the lock: the rest keep to the right, nothing overlaps.
        let mut p = app.prefs().clone();
        p.set_card_button("timer", false).unwrap();
        p.set_card_button("lock", false).unwrap();
        p.set_card_button("system", false).unwrap();
        assert!(p.set_card_button("rocket", false).is_err());
        app.set_prefs(p);
        app.sync_live(5.0);
        let cr = app.content_rect(app.pill_rect(9.0));
        let row = content::quick_row(cr, app.clock_row());
        assert_eq!(row.iter().map(|(_, q)| *q).collect::<Vec<_>>(), [Quick::Calendar, Quick::Screenshot]);
        assert!((row[1].0.right() - (cr.right() - 20.0)).abs() < 0.01, "packed to the right edge");
        assert!(!texts(&app, 9.0, &mut engine).iter().any(|s| s == "Timer" || s == "5 min"));
        assert!(!content::clock_chips(cr, app.clock_row()).iter().any(|(_, p)| *p == Panel::System));
        assert!((app.pill_rect(9.0).h - full).abs() < 0.5, "the row is still there");
        press_quick(&mut app, 9.0, Quick::Calendar);
        assert!(matches!(app.open_content(&app.live(9.5)), OpenContent::Panel(Panel::Calendar)));

        // With every quick button off the card loses the row's height.
        let mut p = app.prefs().clone();
        p.set_card_button("calendar", false).unwrap();
        p.set_card_button("screenshot", false).unwrap();
        app.set_prefs(p);
        app.handle(Event::Key(Key::Escape), 10.0);
        click(&mut app, 12.0);
        assert!((full - app.pill_rect(16.0).h - content::QUICK_H).abs() < 0.5);

        // Switching one back on brings it back.
        let mut p = app.prefs().clone();
        p.set_card_button("timer", true).unwrap();
        app.set_prefs(p);
        assert!(texts(&app, 17.0, &mut engine).iter().any(|s| s == "Timer"));
    }

    #[test]
    fn island_styles_and_a_notched_mac_stays_black() {
        use islet_render::Skin;
        let mut app = App::new(Demo::None, false);
        assert_eq!(app.frame(0.0).skin, Skin::default(), "black to begin with");
        let mut p = app.prefs().clone();
        p.style = "tinted-glass".into();
        p.accent = "pink".into();
        app.set_prefs(p);
        let skin = app.frame(0.0).skin;
        assert!(skin.glass && skin.alpha < 1.0 && skin.color[0] > skin.color[1], "pink-tinted glass: {skin:?}");
        let mut p = app.prefs().clone();
        p.style = "tinted".into();
        app.set_prefs(p);
        let skin = app.frame(0.0).skin;
        assert!(!skin.glass && skin.alpha == 1.0 && skin.color != [0, 0, 0]);

        // The island grows out of a Mac's notch: it has to match it.
        app.set_notch(Some((180.0, 32.0)), 0.0);
        assert_eq!(app.frame(0.0).skin, Skin::default());
    }

    #[test]
    fn shortcuts_open_from_control_centre() {
        use islet_core::prefs::Shortcut;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        let mut p = app.prefs().clone();
        p.shortcuts = vec![
            Shortcut::new("Homework", "/home/me/School").unwrap(),
            Shortcut::new("Mail", "https://mail.example.com").unwrap(),
        ];
        app.set_prefs(p);
        click(&mut app, 0.0);
        let cr = app.content_rect(app.pill_rect(5.0));
        let (button, _) = *content::clock_chips(cr, app.clock_row())
            .iter()
            .find(|(_, p)| *p == Panel::Shortcuts)
            .expect("a shortcuts button");
        press(&mut app, button, 5.0);
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.contains(&"Homework".to_string()) && shown.contains(&"Mail".to_string()), "{shown:?}");
        assert!(app.accessibility(9.0).buttons.iter().any(|(n, _)| n == "Open Mail"));

        // A tap opens it and closes the island.
        let rows = content::list_rows(app.content_rect(app.pill_rect(9.0)), 2);
        press(&mut app, rows[1], 9.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Shortcut("https://mail.example.com".into())]);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn todo_list_ticks_and_removes_from_the_island() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        app.set_prefs(IslandPrefs { card_shown: vec!["todo".into()], ..IslandPrefs::default() });
        let mut todo = islet_core::todo::Todo::default();
        let milk = todo.add("Buy milk").unwrap();
        todo.add("Call mum").unwrap();
        app.set_todo(todo);
        click(&mut app, 0.0);
        let cr = app.content_rect(app.pill_rect(5.0));
        assert!(texts(&app, 5.0, &mut engine).iter().any(|s| s == "2"), "the button's badge counts what's left");
        let (button, _) =
            *content::clock_chips(cr, app.clock_row()).iter().find(|(_, p)| *p == Panel::Todo).expect("a to-do button");
        press(&mut app, button, 5.0);
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.contains(&"Buy milk".to_string()) && shown.contains(&"2 to do".to_string()), "{shown:?}");

        // Tap the first row: ticked, saved, and it moves below the other.
        let rows = content::list_rows(app.content_rect(app.pill_rect(9.0)), 2);
        press(&mut app, rows[0], 9.0);
        let saved = app.take_todo_changes().expect("saved after a tick");
        assert!(saved.items.iter().find(|i| i.id == milk).unwrap().done);
        assert_eq!(app.todo.ordered()[1].id, milk);
        assert!(texts(&app, 10.0, &mut engine).contains(&"1 to do".to_string()));

        // The × on a row deletes it.
        let r = rows[1];
        let (x, y) = (r.x + r.w - 20.0, r.y + r.h / 2.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, 11.0);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, 11.05);
        assert_eq!(app.take_todo_changes().map(|t| t.items.len()), Some(1));

        // Typing happens in Settings: the footer opens it.
        let footer = content::list_footer(app.content_rect(app.pill_rect(12.0)), 1);
        press(&mut app, footer, 12.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Settings("extras".into())]);
    }

    #[test]
    fn world_clocks_show_on_the_clock_card() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        // 4 November 2026, 14:05 UTC; here is UTC.
        app.set_wall(1_793_801_100.0, 0, 0.0);
        let mut p = app.prefs().clone();
        p.world_clocks = vec!["Tokyo".into(), "Atlantis".into(), "New York".into()];
        app.set_prefs(p);
        click(&mut app, 0.0);
        // The same card without world clocks.
        let free_h = {
            let mut none = App::new(Demo::None, false);
            none.set_time(NOW, 0.0);
            click(&mut none, 0.0);
            none.pill_rect(9.0).h
        };
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.contains(&"Tokyo".to_string()) && shown.contains(&"23:05".to_string()), "{shown:?}");
        assert!(shown.contains(&"09:05".to_string()), "New York is on EST in November: {shown:?}");
        assert!(app.pill_rect(9.0).h > free_h, "the card grows a line");
    }

    #[test]
    fn focus_phases_chime_and_peek() {
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.timer_command(TimerCommand::Focus { work: 60.0, brk: 30.0, rounds: 2 }, 0.0);
        app.tick(0.0);
        app.tick(60.5);
        assert_eq!(app.take_alarm_out(), [AlarmOut::Chime]);
        assert_eq!(app.presentation(), Expanded, "the break is announced");
        let mut engine = TextEngine::new();
        assert!(texts(&app, 64.0, &mut engine).iter().any(|s| s == "Break"));
        app.tick(64.0 + AUTO_COLLAPSE_SECS);
        assert_eq!(app.presentation(), Compact, "and the island closes again");
    }

    #[test]
    fn hud_pops_up_briefly_and_respects_its_switch() {
        use islet_core::activity::HUD_SECS;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        assert!(app.report(Report::Hud(Hud::Volume { level: 0.5, muted: false }), 0.0));
        app.tick(0.0);
        assert_eq!(app.presentation(), Compact);
        assert!(app.next_timer(0.5).is_some_and(|w| (w - (HUD_SECS - 0.5)).abs() < 1e-9), "wakes once, to hide it");
        app.tick(HUD_SECS + 0.1);
        assert_eq!(app.presentation(), Idle);

        // Caps lock from the window system, with its switch off: nothing.
        let mut p = app.prefs().clone();
        p.caps_lock_hud = false;
        app.set_prefs(p);
        assert!(!app.handle(Event::CapsLock(true), 5.0));
        assert_eq!(app.presentation(), Idle);

        // With music playing, the HUD takes the pill and music the bubble.
        app.report(Report::Media(Some(song(true))), 10.0);
        app.report(Report::Hud(Hud::Brightness(0.8)), 10.0);
        app.tick(10.0);
        assert_eq!(app.presentation(), Minimal);
        let sun = app
            .elements(11.4, &mut engine)
            .iter()
            .any(|e| matches!(e, Element::Icon { icon: islet_render::elements::Icon::Sun, .. }));
        assert!(sun);
    }

    fn standup(start: i64) -> islet_core::calendar::CalEvent {
        islet_core::calendar::CalEvent {
            summary: "Standup".into(),
            start,
            end: start + 900,
            all_day: false,
            location: Some("Room 4".into()),
            link: None,
        }
    }

    #[test]
    fn calendar_shows_up_next_and_the_agenda() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        let wall0 = 1_800_000_000.0; // the wall clock when t = 0
        app.set_wall(wall0, 3 * 3600, 0.0);
        app.report(Report::Calendar(Some(vec![standup(1_800_001_200), standup(1_800_009_000)])), 0.0);
        app.tick(0.0);
        assert_eq!(app.presentation(), Idle, "20 minutes away: nothing yet");
        let wake = app.next_timer(0.0).unwrap();
        assert!((wake - 600.0).abs() < 1e-6, "wakes exactly 10 minutes before: {wake}");

        app.set_wall(wall0 + 610.0, 3 * 3600, 610.0);
        app.tick(610.0);
        assert_eq!(app.presentation(), Compact);
        let shown = texts(&app, 614.0, &mut engine);
        assert!(shown.iter().any(|s| s == "Standup") && shown.iter().any(|s| s == "in 10 min"), "{shown:?}");

        click(&mut app, 620.0);
        let card = texts(&app, 625.0, &mut engine);
        assert!(card.iter().any(|s| s == "Up next") && card.iter().any(|s| s == "Room 4"), "{card:?}");

        // Five minutes after it starts, it's gone.
        app.handle(Event::Key(Key::Escape), 630.0);
        app.set_wall(wall0 + 1200.0 + 301.0, 3 * 3600, 1501.0);
        app.tick(1501.0);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn deadlines_count_down_on_the_calendar_card() {
        use content::Quick;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        // Wednesday 4 November 2026, 09:00 UTC.
        let now = 1_793_782_800;
        app.set_wall(now as f64, 0, 0.0);
        let ev = |summary: &str, start: i64, all_day| islet_core::calendar::CalEvent {
            summary: summary.into(),
            start,
            end: start + if all_day { 86_400 } else { 3600 },
            all_day,
            location: None,
            link: None,
        };
        let day0 = now - 9 * 3600;
        app.report(
            Report::Calendar(Some(vec![
                ev("Dentist", now + 2 * 3600, false),
                ev("Football practice", now + 26 * 3600, false),
                ev("Lunch with Amina", now + 50 * 3600, false),
                ev("Choir", now + 74 * 3600, false),
                ev("History essay due", day0 + 6 * 86_400, true),
                ev("Maths exam", now + 20 * 86_400 + 3600, false),
                ev("Physics test", now + 30 * 86_400, false),
            ])),
            0.0,
        );
        click(&mut app, 0.0);
        press_quick(&mut app, 5.0, Quick::Calendar);
        let rows = app.upcoming_events();
        let shown: Vec<(&str, &str, bool)> =
            rows.iter().map(|u| (u.when.as_str(), u.name.as_str(), u.deadline)).collect();
        assert_eq!(
            shown,
            [
                ("Due in 6 days", "History essay due", true),
                ("Due in 20 days", "Maths exam", true),
                ("Today · 11:00", "Dentist", false),
                ("Tomorrow · 11:00", "Football practice", false),
            ],
            "the two nearest deadlines lead, then what is on next"
        );
        let card = texts(&app, 9.0, &mut engine);
        assert!(card.iter().any(|s| s == "Due in 6 days") && card.iter().any(|s| s == "Dentist"), "{card:?}");
    }

    #[test]
    fn the_class_timetable_counts_down_to_lessons() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        // Monday 2 November 2026, 08:40 at UTC+3.
        let offset = 3 * 3600;
        let monday = 1_793_577_600; // 00:00 UTC that day
        let wall = |h: i64, m: i64| (monday + h * 3600 + m * 60 - offset) as f64;
        let mut tt = islet_core::timetable::Timetable::default();
        tt.add(0, 9 * 60, 10 * 60, "Maths", "Room 4").unwrap();
        tt.add(0, 11 * 60, 12 * 60, "Physics", "").unwrap();
        tt.add(1, 9 * 60, 10 * 60, "Art", "").unwrap();
        app.set_time(NOW, 0.0);
        app.set_wall(wall(8, 40), offset, 0.0);
        app.set_timetable(tt, 0.0);
        app.tick(0.0);
        assert_eq!(app.presentation(), Idle, "20 minutes away: nothing on the island yet");
        let wake = app.next_timer(0.0).unwrap();
        assert!(wake <= 600.0 + 1e-6, "it wakes for the lesson ten minutes before: {wake}");

        // The clock card says how long there is.
        click(&mut app, 1.0);
        let card = texts(&app, 5.0, &mut engine);
        assert!(card.iter().any(|s| s == "Maths in 20 min"), "{card:?}");
        app.handle(Event::Key(Key::Escape), 6.0);

        // Ten minutes before, it is "up next" like a calendar event, with its room on the agenda.
        app.set_wall(wall(8, 51), offset, 660.0);
        app.tick(660.0);
        assert_eq!(app.presentation(), Compact);
        assert!(texts(&app, 664.0, &mut engine).iter().any(|s| s == "Maths"));
        click(&mut app, 670.0);
        let agenda = texts(&app, 675.0, &mut engine);
        assert!(agenda.iter().any(|s| s == "Room 4") && agenda.iter().any(|s| s == "Physics"), "{agenda:?}");
        assert!(agenda.iter().any(|s| s == "09:00" || s == "9:00 AM"), "lessons show at local time: {agenda:?}");

        // In the gap after Maths, the card counts the free time.
        let mut gap = App::new(Demo::None, false);
        gap.set_time(NOW, 0.0);
        gap.set_wall(wall(10, 15), offset, 0.0);
        gap.set_timetable(app.timetable.clone(), 0.0);
        click(&mut gap, 1.0);
        let shown = texts(&gap, 5.0, &mut engine);
        assert!(shown.iter().any(|s| s == "Free 45 min · then Physics"), "{shown:?}");

        // Lessons stay off the month card: it shows the calendar alone.
        assert!(gap.upcoming_events().is_empty());

        // Tomorrow's lessons are laid out when the day turns.
        gap.set_wall(wall(24 + 8, 55), offset, 100.0);
        gap.handle(Event::Key(Key::Escape), 100.0);
        gap.tick(101.0);
        assert!(texts(&gap, 105.0, &mut engine).iter().any(|s| s == "Art"), "Tuesday's Art is up next");
    }

    /// Point at the island and rest there until it grows.
    fn hover(app: &mut App, t: f64) {
        let r = app.pill_rect(t);
        app.handle(Event::PointerMove { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }, t);
        app.tick(t + HOVER_DELAY);
    }

    fn stats(cpu: f32) -> islet_core::sysmon::Stats {
        let gb = 1 << 30;
        islet_core::sysmon::Stats {
            cpu,
            mem_used: 5 * gb,
            mem_total: 16 * gb,
            disk_used: 400 * gb,
            disk_total: 512 * gb,
            net: None,
        }
    }

    #[test]
    fn pointing_at_the_empty_island_shows_a_status_strip() {
        use islet_core::weather::{Sky, Weather};
        let mut engine = TextEngine::new();
        // With nothing to tell, hovering is what it always was.
        let mut bare = App::new(Demo::None, false);
        bare.set_time(NOW, 0.0);
        hover(&mut bare, 1.0);
        assert_eq!(bare.presentation(), Peek);
        assert!((bare.pill_rect(5.0).w - target_size(Peek, None).0).abs() < 0.5);
        assert_eq!(texts(&bare, 5.0, &mut engine), ["14:05"]);

        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        let w =
            Weather { place: "Kampala".into(), temp_c: 24.3, high_c: None, low_c: None, sky: Sky::Clear, is_day: true };
        app.report(Report::Weather(Some(w)), 0.0);
        app.report(Report::Laptop(laptop(82, false)), 0.0);
        app.tick(0.5);
        assert_eq!(app.presentation(), Idle);
        assert_eq!(texts(&app, 0.9, &mut engine), ["14:05"], "idle: only the time");
        assert!(!app.sysmon_wanted(), "and the processor isn't sampled");

        hover(&mut app, 1.0);
        assert!(app.sysmon_wanted(), "hovering starts the processor reading");
        let wide = app.pill_rect(5.0).w;
        assert!((wide - content::status_width(2)).abs() < 0.5, "room for two things beside the time: {wide}");
        let shown = texts(&app, 5.0, &mut engine);
        assert!(shown.contains(&"14:05".to_string()) && shown.contains(&"24°".to_string()), "{shown:?}");
        assert!(shown.contains(&"82%".to_string()), "{shown:?}");
        // The time is in the middle, exactly where it is on the idle pill.
        let time_x = |a: &App, t: f64, e: &mut TextEngine| {
            a.elements(t, e)
                .iter()
                .find_map(|el| if let Element::Text(i) = el { (i.text == "14:05").then_some(i.x) } else { None })
                .unwrap()
        };
        assert!((time_x(&app, 5.0, &mut engine) - time_x(&bare, 5.0, &mut engine)).abs() < 0.6);

        // The first reading arrives: the strip makes room for it.
        assert!(app.report(Report::System(Some(stats(0.23))), 6.0));
        assert!((app.pill_rect(9.0).w - content::status_width(3)).abs() < 0.5);
        assert!(texts(&app, 9.0, &mut engine).contains(&"23%".to_string()));

        // Pointing away shrinks it back to the plain time, and the sampling stops.
        app.handle(Event::PointerMove { x: 1.0, y: 250.0 }, 10.0);
        assert_eq!(app.presentation(), Idle);
        assert!(!app.sysmon_wanted());
        assert_eq!(texts(&app, 14.0, &mut engine), ["14:05"]);
        assert!((app.pill_rect(14.0).w - target_size(Idle, None).0).abs() < 0.5);

        // Switched off, hovering is plain again; with music playing there is no strip either.
        app.set_prefs(IslandPrefs { hover_status: false, ..IslandPrefs::default() });
        hover(&mut app, 15.0);
        assert!((app.pill_rect(19.0).w - target_size(Peek, None).0).abs() < 0.5);
        assert_eq!(texts(&app, 19.0, &mut engine), ["14:05"]);
        let mut playing = App::new(Demo::None, false);
        playing.set_time(NOW, 0.0);
        playing.report(Report::Laptop(laptop(82, false)), 0.0);
        playing.report(Report::Media(Some(song(true))), 0.0);
        hover(&mut playing, 1.0);
        assert!(!texts(&playing, 5.0, &mut engine).contains(&"82%".to_string()));
    }

    /// The looks, for visual review:
    /// `ISLET_LOOKS_SHEET=/path/out.png cargo test -p islet looks_sheet`
    #[test]
    fn looks_sheet() {
        let Some(out) = std::env::var_os("ISLET_LOOKS_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let pro = |p: IslandPrefs| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.set_prefs(p);
            a
        };
        let date = pro(IslandPrefs { clock_face: "date".into(), ..IslandPrefs::default() });
        let seconds =
            pro(IslandPrefs { clock_face: "seconds".into(), shape: "notch".into(), ..IslandPrefs::default() });
        let mut glow = pro(IslandPrefs::default());
        glow.report(Report::Media(Some(song_with_art(true))), 0.0);
        let mut card = pro(IslandPrefs { shape: "notch".into(), ..IslandPrefs::default() });
        card.report(Report::Media(Some(song_with_art(true))), 0.0);
        click(&mut card, 1.0);
        let apps = [date, seconds, glow, card];
        let (cw, ch) = (WINDOW.0 as u32, 200u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(30.3);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(30.3, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i as u32 % 2 * cw) as i32, (i as u32 / 2 * ch) as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// The free app's new choices, for visual review: 24- and 12-hour
    /// clocks, the notch shape (idle, with music, open) and the clock card
    /// with its stopwatch and to-do buttons switched on.
    /// `ISLET_FREE_SHEET=/path/out.png cargo test -p islet free_sheet`
    #[test]
    fn free_sheet() {
        let Some(out) = std::env::var_os("ISLET_FREE_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let make = |p: IslandPrefs, h24: bool| {
            let mut a = App::new(Demo::None, false);
            a.set_clock_style(h24);
            a.set_time(NOW, 0.0);
            a.set_prefs(p);
            a
        };
        let pill24 = make(IslandPrefs::default(), true);
        let pill12 = make(IslandPrefs { clock_hours: "12".into(), ..IslandPrefs::default() }, true);
        let notch = IslandPrefs { shape: "notch".into(), ..IslandPrefs::default() };
        let notch_idle = make(notch.clone(), true);
        let mut notch_music = make(notch.clone(), true);
        notch_music.report(Report::Media(Some(song_with_art(true))), 0.0);
        let mut notch_card = make(notch.clone(), true);
        notch_card.report(Report::Media(Some(song_with_art(true))), 0.0);
        click(&mut notch_card, 1.0);
        let mut card = make(
            IslandPrefs {
                shape: "notch".into(),
                clock_hours: "12".into(),
                card_shown: vec!["todo".into(), "stopwatch".into()],
                ..IslandPrefs::default()
            },
            true,
        );
        click(&mut card, 0.0);
        let apps = [pill24, pill12, notch_idle, notch_music, notch_card, card];
        let (cw, ch) = (WINDOW.0 as u32, 260u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 3).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let t = 30.3;
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i as u32 % 2 * cw) as i32, (i as u32 / 2 * ch) as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// Control Centre and a timer in each language, for visual review:
    /// `ISLET_LANG_SHOTS=/path/dir cargo test -p islet lang_shots -- --test-threads=1`
    /// (It switches the language for the whole test run, so run it alone.)
    #[test]
    fn lang_shots() {
        let Some(dir) = std::env::var_os("ISLET_LANG_SHOTS") else { return };
        use tiny_skia::Pixmap;
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = TextEngine::new();
        engine.add_system_fonts();
        for (code, _) in islet_core::i18n::LANGUAGES.iter().skip(1) {
            islet_core::i18n::set_language(code);
            let mut cc = App::new(Demo::None, false);
            cc.set_prefs(IslandPrefs { world_clocks: vec!["London".into(), "Tokyo".into()], ..IslandPrefs::default() });
            cc.set_time(NOW, 0.0);
            use islet_core::weather::{Sky, Weather};
            let w = Weather {
                place: "Kampala".into(),
                temp_c: 24.3,
                high_c: Some(27.0),
                low_c: Some(17.0),
                sky: Sky::PartlyCloudy,
                is_day: true,
            };
            cc.report(Report::Weather(Some(w)), 0.0);
            click(&mut cc, 0.5);
            let mut timer = App::new(Demo::None, false);
            timer.set_time(NOW, 0.0);
            timer.timer_command(TimerCommand::Start { secs: 300.0, label: String::new() }, 0.0);
            click(&mut timer, 0.5);
            let mut cal = App::new(Demo::None, false);
            cal.set_time(NOW, 0.0);
            click(&mut cal, 0.5);
            let cr = cal.content_rect(cal.pill_rect(5.0));
            let (r, _) = content::quick_row(cr, cal.clock_row())
                .into_iter()
                .find(|(_, q)| *q == content::Quick::Calendar)
                .unwrap();
            press(&mut cal, r, 5.0);
            for (name, a) in [("cc", &cc), ("timer", &timer), ("calendar", &cal)] {
                let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
                let mut cell = Pixmap::new(cw * 2, ch * 2).unwrap();
                let frame = a.frame(30.0);
                islet_render::draw(&mut cell, &frame, 2.0);
                let clip = islet_render::clip_mask(&frame, cw * 2, ch * 2, 2.0);
                let els = a.elements(30.0, &mut engine);
                islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 2.0, clip.as_ref());
                cell.save_png(dir.join(format!("{code}-{name}.png"))).unwrap();
            }
        }
        islet_core::i18n::set_language("en");
    }

    #[test]
    fn the_phone_can_be_answered_rung_and_shares_to_the_clipboard() {
        use islet_core::activity::{BatteryDevice, DeviceKind, Note};
        use islet_core::phone::{ToPhone, PHONE_DEVICE};
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        let phone = BatteryDevice {
            id: PHONE_DEVICE.into(),
            name: "Pixel 8".into(),
            kind: DeviceKind::Phone,
            percent: 80,
            charging: false,
            parts: Vec::new(),
        };
        app.report(Report::DeviceConnected(phone), 0.0);
        // A message that can be answered: quick replies under it.
        let note = |reply: Option<&str>| Note {
            app: "WhatsApp · Pixel 8".into(),
            summary: "Sam".into(),
            body: "Lunch?".into(),
            reply: reply.map(String::from),
            phone: None,
        };
        app.report(Report::Notification(note(None)), 29.0);
        app.report(Report::Notification(note(None)), 29.5);
        app.report(Report::Notification(note(Some("n7"))), 30.0);
        click(&mut app, 30.5);
        assert!(matches!(app.open_content(&app.live(31.0)), OpenContent::Notes));
        let card = content::below_header(app.content_rect(app.settled_pill()));
        let chips = content::quick_reply_chips(card, &app.quick_replies(), true, app.activities.notes().count());
        assert_eq!(chips.len(), 4, "the four usual replies fit, on two lines");
        assert!(chips.iter().all(|r| r.bottom() <= app.settled_pill().bottom()), "inside the card");
        assert!(app.settled_pill().bottom() <= WINDOW.1, "inside the window, even with more notifications");
        app.take_ui_actions();
        press(&mut app, chips[1], 32.0);
        assert_eq!(
            app.take_ui_actions(),
            vec![UiAction::Phone(ToPhone::Reply { id: "n7".into(), text: "On my way".into() })]
        );
        assert_eq!(app.reply_target(), None, "answered once");
        // Your own replies replace the usual ones.
        app.set_prefs(IslandPrefs {
            phone_replies: vec!["Yes".into(), " ".into(), "No".into()],
            ..IslandPrefs::default()
        });
        assert_eq!(app.quick_replies(), vec!["Yes".to_string(), "No".to_string()]);
        // The menu rings the phone while it is connected.
        let items = app.menu_items(40.0);
        assert!(items.iter().any(|i| i.action == content::MenuAction::RingPhone));
        app.report(Report::DeviceGone(PHONE_DEVICE.into()), 41.0);
        assert!(!app.menu_items(42.0).iter().any(|i| i.action == content::MenuAction::RingPhone));
        // Text shared from the phone goes onto the clipboard, and the island says so.
        app.take_ui_actions();
        app.report(Report::Shared("Pixel 8".into(), "Room 12B".into()), 50.0);
        assert_eq!(app.take_ui_actions(), vec![UiAction::CopyText("Room 12B".into())]);
        let newest = app.activities.notes().next().unwrap();
        assert_eq!((newest.app.as_str(), newest.summary.as_str()), ("Pixel 8", "Copied from your phone"));
    }

    /// A phone message with its quick replies, for review:
    /// `ISLET_REPLY_SHOT=/path/out.png cargo test -p islet reply_shot`
    #[test]
    fn reply_shot() {
        let Some(out) = std::env::var_os("ISLET_REPLY_SHOT") else { return };
        use tiny_skia::Pixmap;
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.report(
            Report::Notification(islet_core::activity::Note {
                app: "WhatsApp · Pixel 8".into(),
                summary: "Sam".into(),
                body: "Lunch at 1? The usual place".into(),
                reply: Some("n7".into()),
                phone: None,
            }),
            1.0,
        );
        click(&mut app, 1.5);
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut cell = Pixmap::new(cw * 2, ch * 2).unwrap();
        cell.fill(tiny_skia::Color::from_rgba8(52, 62, 110, 255));
        let frame = app.frame(30.0);
        islet_render::draw(&mut cell, &frame, 2.0);
        let clip = islet_render::clip_mask(&frame, cw * 2, ch * 2, 2.0);
        let els = app.elements(30.0, &mut engine);
        islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 2.0, clip.as_ref());
        cell.save_png(out).unwrap();
    }

    /// The island opening and closing, frame by frame, for review:
    /// `ISLET_ANIM_SHOTS=/path/dir cargo test -p islet anim_frames`
    /// (one strip each: Control Centre opening, a song's card opening, Control Centre closing).
    #[test]
    fn anim_frames() {
        let Some(dir) = std::env::var_os("ISLET_ANIM_SHOTS") else { return };
        use tiny_skia::Pixmap;
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = TextEngine::new();
        let times: Vec<f64> = (0..10).map(|i| f64::from(i) * 0.05).collect();
        let shoot = |a: &App, t: f64, engine: &mut TextEngine| -> Pixmap {
            let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
            let mut cell = Pixmap::new(cw, ch).unwrap();
            cell.fill(tiny_skia::Color::from_rgba8(52, 62, 110, 255));
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(t, engine);
            islet_render::elements::draw_elements(&mut cell, &els, engine, 1.0, clip.as_ref());
            cell
        };
        let strip = |name: &str, cells: Vec<Pixmap>| {
            let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
            let mut out = Pixmap::new(cw * 5, ch * 2).unwrap();
            for (i, c) in cells.iter().enumerate() {
                let (x, y) = ((i % 5) as i32 * cw as i32, (i / 5) as i32 * ch as i32);
                out.draw_pixmap(
                    x,
                    y,
                    c.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
            out.save_png(dir.join(format!("{name}.png"))).unwrap();
        };
        // Control Centre opening from the empty island.
        let mut a = App::new(Demo::None, false);
        a.set_time(NOW, 0.0);
        click(&mut a, 1.0);
        let start = 1.05;
        strip("open-cc", times.iter().map(|dt| shoot(&a, start + dt, &mut engine)).collect());
        // …and closing again.
        a.handle(Event::Key(Key::Escape), 5.0);
        strip("close-cc", times.iter().map(|dt| shoot(&a, 5.0 + dt, &mut engine)).collect());
        // A song's card opening from the compact pill.
        let mut m = App::new(Demo::None, false);
        m.set_time(NOW, 0.0);
        m.report(Report::Media(Some(song(true))), 0.0);
        click(&mut m, 3.0);
        strip("open-music", times.iter().map(|dt| shoot(&m, 3.05 + dt, &mut engine)).collect());
    }

    /// A made-up photo for Control Centre: a dusk sky over hills.
    fn dusk_photo() -> islet_core::activity::ArtImage {
        use tiny_skia::{
            Color, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, SpreadMode, Transform,
        };
        let mut pm = Pixmap::new(900, 600).unwrap();
        let sky = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, 600.0),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(40, 60, 140, 255)),
                GradientStop::new(0.6, Color::from_rgba8(230, 120, 90, 255)),
                GradientStop::new(1.0, Color::from_rgba8(250, 200, 120, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        pm.fill_rect(
            tiny_skia::Rect::from_xywh(0.0, 0.0, 900.0, 600.0).unwrap(),
            &Paint { shader: sky, ..Paint::default() },
            Transform::identity(),
            None,
        );
        let mut hill = Paint::default();
        hill.set_color_rgba8(30, 25, 50, 255);
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, 600.0);
        pb.line_to(0.0, 430.0);
        pb.quad_to(260.0, 330.0, 520.0, 450.0);
        pb.quad_to(720.0, 380.0, 900.0, 420.0);
        pb.line_to(900.0, 600.0);
        pb.close();
        pm.fill_path(&pb.finish().unwrap(), &hill, tiny_skia::FillRule::Winding, Transform::identity(), None);
        crate::providers::art::photo(&pm.encode_png().unwrap()).unwrap()
    }

    /// Control Centre in each style, with a photo and a custom tint, for review:
    /// `ISLET_CC_SHOTS=/path/dir cargo test -p islet cc_shots`
    #[test]
    fn cc_shots() {
        let Some(dir) = std::env::var_os("ISLET_CC_SHOTS") else { return };
        use islet_core::connectivity::{BtState, ConnUpdate};
        use islet_core::weather::{Sky, Weather};
        use tiny_skia::Pixmap;
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = TextEngine::new();
        let photo = dusk_photo();
        let shots: [(&str, &str, bool, &str, &str); 7] = [
            ("classic", "classic", false, "black", ""),
            ("modules", "modules", false, "black", ""),
            ("sliders", "sliders", false, "black", ""),
            ("dock", "dock", false, "black", ""),
            ("dock-photo", "dock", true, "black", ""),
            ("modules-tint", "modules", false, "tinted", "#d6336c"),
            ("sliders-photo", "sliders", true, "black", ""),
        ];
        for (name, style, with_photo, look, tint) in shots {
            let mut a = App::new(Demo::None, false);
            a.set_prefs(IslandPrefs {
                cc_style: style.into(),
                cc_photo: with_photo,
                style: look.into(),
                tint: tint.into(),
                ..IslandPrefs::default()
            });
            a.set_cc_photo(Some(photo.clone()));
            a.set_time(NOW, 0.0);
            let w = Weather {
                place: "Kampala".into(),
                temp_c: 24.3,
                high_c: Some(27.0),
                low_c: Some(17.0),
                sky: Sky::PartlyCloudy,
                is_day: true,
            };
            a.report(Report::Weather(Some(w)), 0.0);
            a.report(Report::Connectivity(ConnUpdate::Wifi(wifi(Some("Home")))), 0.0);
            let bt = BtState { available: true, powered: true, ..BtState::default() };
            a.report(Report::Connectivity(ConnUpdate::Bluetooth(bt)), 0.0);
            a.report(Report::Volume(0.55, false), 0.0);
            a.report(Report::Brightness(0.8), 0.0);
            click(&mut a, 0.5);
            let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
            let mut cell = Pixmap::new(cw * 2, ch * 2).unwrap();
            let frame = a.frame(30.0);
            islet_render::draw(&mut cell, &frame, 2.0);
            let clip = islet_render::clip_mask(&frame, cw * 2, ch * 2, 2.0);
            let els = a.elements(30.0, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 2.0, clip.as_ref());
            cell.save_png(dir.join(format!("{name}.png"))).unwrap();
        }
    }

    /// The Controls panel, for visual review:
    /// `ISLET_CONTROLS_SHEET=/path/out.png cargo test -p islet controls_sheet`
    #[test]
    fn controls_sheet() {
        let Some(out) = std::env::var_os("ISLET_CONTROLS_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let mut both = App::new(Demo::None, false);
        both.set_time(NOW, 0.0);
        both.report(Report::Volume(0.45, false), 0.0);
        open_panel(&mut both, Panel::Controls, 0.0);
        both.report(Report::Brightness(0.8), 6.0);
        let mut card = App::new(Demo::None, false);
        card.set_time(NOW, 0.0);
        click(&mut card, 0.0);
        let mut system = App::new(Demo::None, false);
        system.set_time(NOW, 0.0);
        open_panel(&mut system, Panel::System, 0.0);
        let busy = islet_core::sysmon::Stats { net: Some((1_258_291, 80 * 1024)), ..stats(0.37) };
        system.report(Report::System(Some(busy)), 6.0);
        let health = islet_core::sysmon::BatteryHealth { percent: 87, cycles: Some(312) };
        system.report(Report::BatteryHealth(Some(health)), 6.5);
        let mut alert = App::new(Demo::None, false);
        alert.set_time(NOW, 0.0);
        let hog = islet_core::hog::Hog { pid: 1, name: "Video Tool".into(), kind: islet_core::hog::Kind::Cpu(0.62) };
        alert.report(Report::Hog(Some(hog)), 1.0);
        click(&mut alert, 2.0);
        let apps = [both, card, system, alert];
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(30.0);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(30.0, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i as u32 % 2 * cw) as i32, (i as u32 / 2 * ch) as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// The album-colour border and an installed font, for visual review:
    /// `ISLET_LOOK_SHEET=/path/out.png cargo test -p islet look_sheet`
    #[test]
    fn look_sheet() {
        let Some(out) = std::env::var_os("ISLET_LOOK_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let font = islet_render::text::installed_fonts().into_iter().find(|f| f.family.contains("Serif"));
        let make = |open: bool| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.report(Report::Media(Some(song_with_art(true))), 0.0);
            if open {
                click(&mut a, 1.0);
            }
            a
        };
        let mut modes = App::new(Demo::None, false);
        modes.set_time(NOW, 0.0);
        modes.report(Report::Modes { airplane: Some(true), dnd: Some(true), hotspot: None, saver: None }, 0.0);
        let apps = [make(false), make(true), modes, make(true)];
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let mut engine = TextEngine::new();
            if i >= 2 {
                if let Some(f) = &font {
                    engine.set_font(Some((&f.family, &f.files)));
                }
            }
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(30.0);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(30.0, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i as u32 % 2 * cw) as i32, (i as u32 / 2 * ch) as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// The hovered island's status strip, for visual review:
    /// `ISLET_STRIP_SHEET=/path/out.png cargo test -p islet strip_sheet`
    #[test]
    fn strip_sheet() {
        let Some(out) = std::env::var_os("ISLET_STRIP_SHEET") else { return };
        use islet_core::weather::{Sky, Weather};
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let make = |weather: bool, battery: Option<(u8, bool)>, cpu: Option<f32>| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            if weather {
                let w = Weather {
                    place: "Kampala".into(),
                    temp_c: 24.3,
                    high_c: None,
                    low_c: None,
                    sky: Sky::PartlyCloudy,
                    is_day: true,
                };
                a.report(Report::Weather(Some(w)), 0.0);
            }
            if let Some((p, c)) = battery {
                a.report(Report::Laptop(laptop(p, c)), 0.0);
            }
            if let Some(c) = cpu {
                a.report(Report::System(Some(stats(c))), 0.0);
            }
            hover(&mut a, 1.0);
            a
        };
        let apps = [
            make(false, None, None),
            make(true, None, None),
            make(true, Some((82, false)), None),
            make(true, Some((100, true)), Some(0.07)),
            make(false, Some((14, false)), Some(0.96)),
            make(false, Some((57, false)), None),
        ];
        let (cw, ch) = (WINDOW.0 as u32, 70u32);
        let mut sheet = Pixmap::new(cw, ch * apps.len() as u32).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(9.0);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(9.0, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(
                0,
                (i as u32 * ch) as i32,
                cell.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    fn open_panel(app: &mut App, p: Panel, t: f64) {
        click(app, t);
        let cr = app.content_rect(app.pill_rect(t + 5.0));
        let (r, _) = content::clock_chips(cr, app.clock_row()).into_iter().find(|(_, x)| *x == p).unwrap();
        press(app, r, t + 5.0);
    }

    #[test]
    fn the_controls_panel_has_a_slider_for_each_app_playing_sound() {
        use islet_core::mixer::AppVolume;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        app.report(Report::Volume(0.5, false), 0.0);
        open_panel(&mut app, Panel::Controls, 0.0);
        app.take_ui_actions();
        let apps: Vec<AppVolume> = (0..6)
            .map(|i| AppVolume { id: format!("{i}"), name: format!("App {i}"), level: 0.8, muted: i == 1 })
            .collect();
        app.report(Report::Mixer(Some(apps)), 9.0);
        // The volume slider, and four apps at most.
        assert!((app.pill_rect(14.0).h - content::controls_height(1 + content::MIXER_APPS)).abs() < 0.5);
        let shown = texts(&app, 14.0, &mut engine);
        assert!(shown.contains(&"App 0".to_string()) && shown.contains(&"App 3".to_string()), "{shown:?}");
        assert!(!shown.contains(&"App 4".to_string()), "{shown:?}");

        // Its volume is set once, when the slider is let go.
        let cr = app.content_rect(app.pill_rect(14.0));
        let sliders = content::tune_sliders(cr, true, false, 4);
        let (r, _) = sliders.iter().find(|(_, t)| *t == content::Tune::App(2)).unwrap();
        let y = r.y + r.h / 2.0;
        app.handle(Event::PointerDown { x: r.right() - 10.0, y, button: Button::Primary }, 15.0);
        app.handle(Event::PointerMove { x: r.x + 10.0, y }, 15.1);
        // A reading arriving mid-drag doesn't move the rows.
        app.report(Report::Mixer(Some(Vec::new())), 15.15);
        assert!(app.take_ui_actions().is_empty(), "not while dragging");
        app.handle(Event::PointerUp { x: r.x + 10.0, y, button: Button::Primary }, 15.2);
        assert_eq!(app.take_ui_actions(), [UiAction::SetAppVolume("2".into(), 0)]);
        let names: Vec<String> = app.accessibility(16.0).buttons.into_iter().map(|(n, _)| n).collect();
        assert!(names.contains(&"App 2 volume, 0%".to_string()), "{names:?}");

        // The new reading after the change; none at all (macOS) shows none.
        app.report(Report::Mixer(None), 17.0);
        assert!((app.pill_rect(22.0).h - content::controls_height(1)).abs() < 0.5);
    }

    #[test]
    fn the_controls_panel_sets_volume_brightness_and_the_look() {
        use content::Tune;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        app.report(Report::Volume(0.3, false), 0.0);
        open_panel(&mut app, Panel::Controls, 0.0);
        assert_eq!(
            app.take_ui_actions(),
            [UiAction::ReadBrightness, UiAction::ReadMixer],
            "opening asks for the screen's brightness and the apps' volumes"
        );
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.contains(&"Controls".to_string()) && shown.contains(&"30%".to_string()), "{shown:?}");
        assert!((app.pill_rect(9.0).h - content::controls_height(1)).abs() < 0.5, "one slider so far");

        // The reading arrives: a second slider, without a pop-up.
        app.report(Report::Brightness(0.6), 9.5);
        assert!(app.live(9.6).is_empty());
        assert!((app.pill_rect(14.0).h - content::controls_height(2)).abs() < 0.5);
        assert!(texts(&app, 14.0, &mut engine).contains(&"60%".to_string()));

        // Dragging volume follows the pointer.
        let cr = app.content_rect(app.pill_rect(14.0));
        let sliders = content::tune_sliders(cr, true, true, 0);
        let (vol, _) = sliders.iter().find(|(_, t)| *t == Tune::Volume).unwrap();
        let y = vol.y + vol.h / 2.0;
        app.handle(Event::PointerDown { x: vol.x + 10.0, y, button: Button::Primary }, 15.0);
        assert_eq!(app.take_volume(), Some(0.0));
        app.handle(Event::PointerMove { x: vol.right() - 10.0, y }, 15.1);
        assert_eq!(app.take_volume(), Some(1.0));
        app.handle(Event::PointerUp { x: vol.right() - 10.0, y, button: Button::Primary }, 15.2);
        assert_eq!(app.presentation(), Expanded, "the panel stays open");
        // Brightness is set once, when the slider is let go, and never to black.
        let (bri, _) = sliders.iter().find(|(_, t)| *t == Tune::Brightness).unwrap();
        let by = bri.y + bri.h / 2.0;
        app.handle(Event::PointerDown { x: bri.right() - 10.0, y: by, button: Button::Primary }, 16.0);
        app.handle(Event::PointerMove { x: bri.x + 10.0, y: by }, 16.1);
        assert_eq!(app.take_brightness(), None, "not while dragging");
        app.handle(Event::PointerUp { x: bri.x + 10.0, y: by, button: Button::Primary }, 16.2);
        assert_eq!(app.take_brightness(), Some(0.05));
        // The computer's echo of that change shows no pop-up.
        app.report(Report::Hud(Hud::Brightness(0.05)), 16.5);
        assert!(app.live(16.6).is_empty());

        // The button switches the look.
        press(&mut app, content::dark_mode_button(cr, 2), 20.0);
        assert_eq!(app.take_ui_actions(), [UiAction::DarkMode]);
        let names: Vec<String> = app.accessibility(21.0).buttons.into_iter().map(|(n, _)| n).collect();
        assert!(
            names.contains(&"Volume, 100%".to_string()) && names.contains(&"Brightness, 5%".to_string()),
            "{names:?}"
        );

        // Hidden in Settings, the button is gone from the clock card.
        let mut off = App::new(Demo::None, false);
        off.set_time(NOW, 0.0);
        let mut p = IslandPrefs::default();
        p.set_card_button("controls", false).unwrap();
        off.set_prefs(p);
        click(&mut off, 0.0);
        let cr = off.content_rect(off.pill_rect(5.0));
        assert!(!content::clock_chips(cr, off.clock_row()).iter().any(|(_, p)| *p == Panel::Controls));
    }

    #[test]
    fn the_clock_card_never_squeezes_wifi_and_bluetooth_away() {
        let pill = Rect::new(24.0, 0.0, 372.0, 232.0);
        let everything = ClockRow {
            shelf: true,
            clipboard: true,
            shortcuts: true,
            todo: true,
            stopwatch: true,
            ..ClockRow::default()
        };
        let chips = content::clock_chips(pill, everything);
        let tools = chips.iter().filter(|(_, p)| !matches!(p, Panel::Wifi | Panel::Bluetooth)).count();
        assert_eq!(tools, content::MAX_TOOLS, "seven are on, five fit");
        assert!(chips.iter().all(|(r, _)| r.w >= 32.0), "every button keeps its size: {chips:?}");
        for pair in chips.windows(2) {
            assert!(pair[0].0.right() <= pair[1].0.x + 0.01, "no overlap: {pair:?}");
        }
        // The shelf (it only shows with files on it) and the newest tools stay.
        for keep in [Panel::Shelf, Panel::Controls, Panel::System] {
            assert!(chips.iter().any(|(_, p)| *p == keep), "{keep:?}");
        }
        // With few tools, nothing is dropped.
        assert_eq!(content::clock_chips(pill, ClockRow::default()).len(), 4);
    }

    #[test]
    fn the_system_panel_adds_network_speed_and_battery_health() {
        use islet_core::sysmon::BatteryHealth;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        open_panel(&mut app, Panel::System, 0.0);
        assert_eq!(app.take_ui_actions(), [UiAction::ReadBatteryHealth], "opening reads the battery's health once");
        app.report(Report::System(Some(stats(0.2))), 6.0);
        assert!((app.pill_rect(10.0).h - content::system_height(0)).abs() < 0.5, "no extra lines yet");
        // The second reading knows the traffic; the battery answers too.
        let busy = islet_core::sysmon::Stats { net: Some((1_258_291, 80 * 1024)), ..stats(0.2) };
        app.report(Report::System(Some(busy)), 11.0);
        app.report(Report::BatteryHealth(Some(BatteryHealth { percent: 87, cycles: Some(312) })), 11.5);
        assert!((app.pill_rect(16.0).h - content::system_height(2)).abs() < 0.5);
        let shown = texts(&app, 16.0, &mut engine);
        for want in ["Network", "1.2 MB/s down · 80 KB/s up", "Battery health", "87% · 312 cycles"] {
            assert!(shown.iter().any(|s| s == want), "{want}: {shown:?}");
        }
        assert!(content::system_height(2) + 16.0 <= WINDOW.1, "it still fits the window");
        // A desktop has no battery line.
        app.report(Report::BatteryHealth(None), 17.0);
        assert!(!texts(&app, 20.0, &mut engine).iter().any(|s| s == "Battery health"));
    }

    fn song_with_art(playing: bool) -> MediaInfo {
        let art = islet_core::activity::ArtImage {
            width: 2,
            height: 2,
            rgba: Arc::new([200, 60, 90, 255].repeat(4)),
            dominant: [200, 60, 90],
        };
        MediaInfo { art: Some(art), duration: Some(200.0), position: Some(50.0), ..song(playing) }
    }

    #[test]
    fn the_hotspot_and_power_saving_show_on_the_island() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        let modes = |hotspot, saver| Report::Modes { airplane: None, dnd: None, hotspot, saver };
        let icons = |app: &App, t: f64, engine: &mut TextEngine| -> Vec<(Icon, [u8; 3])> {
            app.elements(t, engine)
                .into_iter()
                .filter_map(|e| match e {
                    Element::Icon { icon: i @ (Icon::Hotspot | Icon::Leaf), color, .. } => Some((i, color)),
                    _ => None,
                })
                .collect()
        };
        // How things are at start: no pop-up.
        app.report(modes(Some(false), Some(false)), 0.0);
        assert!(app.live(0.1).is_empty());
        // The hotspot comes on: a pop-up, then green waves on the empty island.
        app.report(modes(Some(true), None), 1.0);
        assert!(matches!(app.live(1.1).first(), Some(Live::Hud(Hud::Hotspot(true)))));
        assert_eq!(app.accessibility(1.1).label, "Hotspot on");
        assert!(texts(&app, 1.5, &mut engine).iter().any(|s| s == "Hotspot"));
        app.tick(10.0);
        assert_eq!(icons(&app, 10.0, &mut engine), [(Icon::Hotspot, content::GREEN)]);
        // Power saving: a pop-up, a yellow leaf, and the battery yellow in the strip.
        app.report(Report::Laptop(laptop(64, false)), 10.5);
        app.tick(20.0);
        app.report(modes(None, Some(true)), 21.0);
        assert!(matches!(app.live(21.1).first(), Some(Live::Hud(Hud::PowerSaver(true)))));
        app.tick(30.0);
        assert_eq!(icons(&app, 30.0, &mut engine), [(Icon::Hotspot, content::GREEN), (Icon::Leaf, content::YELLOW)]);
        let battery = app.status_items().into_iter().find(|i| matches!(i.icon, Icon::Battery(_))).unwrap();
        assert_eq!(battery.color, content::YELLOW);
        assert!(
            app.accessibility(30.0).label.ends_with("Hotspot on, Power saving on"),
            "{}",
            app.accessibility(30.0).label
        );
        // Off again: gone.
        app.report(modes(Some(false), Some(false)), 31.0);
        app.tick(40.0);
        assert!(icons(&app, 40.0, &mut engine).is_empty());
    }

    #[test]
    fn airplane_mode_and_do_not_disturb_show_on_the_island() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        let icons = |app: &App, t: f64, engine: &mut TextEngine| -> Vec<Icon> {
            app.elements(t, engine)
                .into_iter()
                .filter_map(|e| match e {
                    Element::Icon { icon: i @ (Icon::Airplane | Icon::Moon), .. } => Some(i),
                    _ => None,
                })
                .collect()
        };
        // How things are at start: shown, but no pop-up.
        app.report(Report::Modes { airplane: Some(false), dnd: Some(true), hotspot: None, saver: None }, 0.0);
        assert!(app.live(0.1).is_empty(), "the first reading doesn't pop up");
        assert_eq!(icons(&app, 0.5, &mut engine), [Icon::Moon]);
        assert!(app.has_content(0.5));
        assert!(app.accessibility(0.5).label.ends_with("Do Not Disturb on"), "{}", app.accessibility(0.5).label);

        // Airplane mode turns on: a pop-up, then the plane beside the moon.
        app.report(Report::Modes { airplane: Some(true), dnd: None, hotspot: None, saver: None }, 1.0);
        assert!(matches!(app.live(1.1).first(), Some(Live::Hud(Hud::Airplane(true)))));
        assert_eq!(app.accessibility(1.1).label, "Airplane mode on");
        app.tick(10.0);
        assert!(app.live(10.0).is_empty());
        assert_eq!(icons(&app, 10.0, &mut engine), [Icon::Airplane, Icon::Moon]);
        assert!(texts(&app, 30.0, &mut engine).contains(&"14:05".to_string()), "the time still shows");

        // Do Not Disturb off: "Off", and the moon goes.
        app.report(Report::Modes { airplane: None, dnd: Some(false), hotspot: None, saver: None }, 11.0);
        assert!(matches!(app.live(11.1).first(), Some(Live::Hud(Hud::DoNotDisturb(false)))));
        app.tick(20.0);
        assert_eq!(icons(&app, 20.0, &mut engine), [Icon::Airplane]);

        // Switched off in Settings: neither icons nor pop-ups.
        app.set_prefs(IslandPrefs { mode_indicators: false, ..IslandPrefs::default() });
        assert!(icons(&app, 20.0, &mut engine).is_empty());
        app.report(Report::Modes { airplane: Some(false), dnd: None, hotspot: None, saver: None }, 21.0);
        assert!(app.live(21.1).is_empty());
    }

    #[test]
    fn a_playing_song_borders_the_island_in_its_cover_colour() {
        let mut app = App::new(Demo::None, false);
        assert_eq!(app.frame(0.0).skin.border, None, "nothing playing: no border");
        app.report(Report::Media(Some(song_with_art(true))), 1.0);
        let skin = app.frame(2.0).skin;
        assert_eq!(skin.border, Some([200, 60, 90]));
        assert_eq!(skin.color, [0, 0, 0], "otherwise the plain black island");
        app.report(Report::Media(Some(song_with_art(false))), 3.0);
        assert_eq!(app.frame(4.0).skin.border, None, "paused: gone");
        app.report(Report::Media(Some(song_with_art(true))), 5.0);
        app.set_prefs(IslandPrefs { album_border: false, ..IslandPrefs::default() });
        assert_eq!(app.frame(6.0).skin.border, None, "switched off in Settings");
    }

    #[test]
    fn the_clock_setting_picks_12_or_24_hours_whatever_the_language() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_clock_style(true); // a language that writes 14:05
        app.set_time(NOW, 0.0);
        assert_eq!(texts(&app, 1.0, &mut engine), ["14:05"]);
        app.set_prefs(IslandPrefs { clock_hours: "12".into(), ..IslandPrefs::default() });
        assert_eq!(texts(&app, 1.0, &mut engine), ["2:05", "PM"], "12-hour, chosen in Settings");
        app.set_prefs(IslandPrefs { clock_hours: "24".into(), ..IslandPrefs::default() });
        app.set_clock_style(false); // a language that writes 2:05 PM
        assert_eq!(texts(&app, 1.0, &mut engine), ["14:05"], "24-hour stays");
        app.set_prefs(IslandPrefs::default());
        assert_eq!(texts(&app, 1.0, &mut engine), ["2:05", "PM"], "automatic follows the language");
    }

    #[test]
    fn looks_glow_visualizer_notch_and_clock_faces() {
        let mut engine = TextEngine::new();
        // The plain island: a pill with the time.
        let mut plain = App::new(Demo::None, false);
        plain.set_time(NOW, 0.0);
        assert_eq!(texts(&plain, 1.0, &mut engine), ["14:05"]);
        assert!(!plain.frame(1.0).flat_top);

        let looks = IslandPrefs { shape: "notch".into(), clock_face: "date".into(), ..IslandPrefs::default() };
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.set_prefs(looks);
        // The date face, on a notch-shaped island.
        assert_eq!(texts(&app, 1.0, &mut engine), ["Wed 4", "14:05"]);
        assert!(app.frame(1.0).flat_top);
        assert_eq!(app.next_timer(1.0).map(|w| w > 1.5), Some(true), "no ticking for the date face");
        // Moved down from the top edge, it is a pill again.
        app.set_top(12.0);
        assert!(!app.frame(1.0).flat_top);
        app.set_top(0.0);

        // The seconds face ticks each second, but not with Power saver.
        app.set_prefs(IslandPrefs { clock_face: "seconds".into(), ..IslandPrefs::default() });
        assert_eq!(texts(&app, 1.0, &mut engine), ["14:05:42"]);
        let wake = app.next_timer(1.0).unwrap();
        assert!(wake - 1.0 <= 1.02, "wakes for the next second: {wake}");
        assert!(app.set_time(LocalTime { second: 43, ..NOW }, 2.0), "a new second redraws");
        app.set_prefs(IslandPrefs {
            clock_face: "seconds".into(),
            performance: "saver".into(),
            ..IslandPrefs::default()
        });
        assert!(!app.set_time(LocalTime { second: 44, ..NOW }, 3.0));
        assert!(app.next_timer(3.0).unwrap() - 3.0 > 1.5);

        // Music: the cover's colour glows, and the progress bar becomes moving bars.
        app.set_prefs(IslandPrefs::default());
        app.report(Report::Media(Some(song_with_art(true))), 4.0);
        assert_eq!(app.frame(8.0).skin.glow, Some([200, 60, 90]));
        click(&mut app, 8.0);
        let bars = |a: &App, t: f64, e: &mut TextEngine| {
            a.elements(t, e).iter().filter(|el| matches!(el, Element::Bar { .. })).count()
        };
        assert!(bars(&app, 12.0, &mut engine) > 40, "a bar for every slice of the song");
        // Paused: no glow. Switched off: the plain bar again.
        app.report(Report::Media(Some(song_with_art(false))), 13.0);
        assert_eq!(app.frame(14.0).skin.glow, None);
        app.report(Report::Media(Some(song_with_art(true))), 15.0);
        app.set_prefs(IslandPrefs { visualizer: false, album_glow: false, ..IslandPrefs::default() });
        assert!(bars(&app, 16.0, &mut engine) < 20);
        assert_eq!(app.frame(16.0).skin.glow, None);
    }

    #[test]
    fn the_right_click_menu_offers_your_shortcuts() {
        use content::MenuAction;
        use islet_core::prefs::Shortcut;
        let shortcuts: Vec<Shortcut> = ["Homework", "Timetable", "Music"]
            .iter()
            .map(|n| Shortcut::new(n, &format!("https://example.com/{n}")).unwrap())
            .collect();
        let prefs = IslandPrefs { shortcuts, ..IslandPrefs::default() };
        let none = App::new(Demo::None, false);
        assert!(!none.menu_items(1.0).iter().any(|m| matches!(m.action, MenuAction::Shortcut(_))), "none yet");

        let mut app = App::new(Demo::None, false);
        app.set_prefs(prefs.clone());
        let items = app.menu_items(1.0);
        let names: Vec<&str> =
            items.iter().filter(|m| matches!(m.action, MenuAction::Shortcut(_))).map(|m| m.label.as_str()).collect();
        assert_eq!(names, ["Homework", "Timetable"], "the first two, above Quit");
        assert_eq!(items.last().map(|m| m.action), Some(MenuAction::Quit));
        // Tapping one opens it and closes the menu.
        app.handle(Event::PointerDown { x: 210.0, y: 18.0, button: Button::Secondary }, 2.0);
        app.handle(Event::PointerUp { x: 210.0, y: 18.0, button: Button::Secondary }, 2.05);
        let row = menu_row(&app, 6.0, MenuAction::Shortcut(1));
        press(&mut app, row, 6.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Shortcut("https://example.com/Timetable".into())]);
        assert!(!app.presentation().is_open());

        // With music and lyrics the menu is full: it never grows past the window.
        let mut busy = App::new(Demo::None, false);
        busy.set_prefs(IslandPrefs { lyrics: true, ..prefs });
        busy.report(Report::Media(Some(song(true))), 0.0);
        assert!(busy.menu_items(1.0).len() <= content::MENU_MAX_ROWS);
    }

    #[test]
    fn a_new_screenshot_shows_its_thumbnail_and_opens_on_a_tap() {
        use islet_core::activity::Custom;
        use islet_core::screenshot::ACTIVITY_ID;
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        let shot = Custom {
            id: ACTIVITY_ID.into(),
            title: "Screenshot".into(),
            subtitle: "Screenshot 2026-11-04 140509.png".into(),
            progress: Some(1.0),
            color: None,
            open: Some("/home/a/Pictures/Screenshots/Screenshot 2026-11-04 140509.png".into()),
            image: song_with_art(true).art,
        };
        assert!(app.report(Report::Custom(shot), 1.0));
        app.tick(1.0);
        assert_eq!(app.presentation(), Compact);
        let els = app.elements(4.0, &mut engine);
        assert!(els.iter().any(|e| matches!(e, Element::Art { .. })), "the thumbnail, not a progress ring");
        assert!(!els.iter().any(|e| matches!(e, Element::Ring { .. })));
        let words: Vec<String> = texts(&app, 4.0, &mut engine).into_iter().filter(|s| !s.is_empty()).collect();
        assert_eq!(words, ["Screenshot"], "and no percentage");
        assert_eq!(app.frame_interval(4.0), None, "nothing about it moves");
        // Open the card, then tap it: the picture opens.
        click(&mut app, 5.0);
        let card = texts(&app, 9.0, &mut engine);
        assert!(
            card.iter().any(|s| s == "Tap to open") && card.iter().any(|s| s.starts_with("Screenshot 2026")),
            "{card:?}"
        );
        click(&mut app, 10.0);
        assert_eq!(
            app.take_ui_actions(),
            [UiAction::Path("/home/a/Pictures/Screenshots/Screenshot 2026-11-04 140509.png".into())]
        );
        // The watcher takes it away after a few seconds.
        app.report(Report::CustomEnded(ACTIVITY_ID.into()), 12.0);
        assert!(app.live(12.5).is_empty());
    }

    #[test]
    fn a_program_hogging_the_computer_gets_an_alert_with_a_way_out() {
        use islet_core::hog::{Hog, Kind};
        let mut engine = TextEngine::new();
        let hog = |name: &str, pid| Hog { pid, name: name.into(), kind: Kind::Cpu(0.62) };
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        assert!(app.report(Report::Hog(Some(hog("Video Tool", 812))), 1.0));
        app.tick(1.0);
        assert_eq!(app.presentation(), Compact, "it shows like any other activity");
        click(&mut app, 2.0);
        let card = texts(&app, 6.0, &mut engine);
        for want in ["Video Tool", "is using 62% of the processor", "Ignore", "Close it"] {
            assert!(card.iter().any(|s| s == want), "{want}: {card:?}");
        }
        assert!(app.accessibility(6.0).buttons.iter().any(|(n, _)| n == "Close Video Tool"));

        // Close asks that program to quit, and the alert goes.
        let [_, (close, _)] = content::hog_buttons(app.card_rect(6.0));
        press(&mut app, close, 7.0);
        assert_eq!(app.take_ui_actions(), [UiAction::CloseProgram(812)]);
        app.tick(8.0);
        assert!(app.live(8.0).is_empty());
        // While it shuts down it isn't announced again; another program is.
        assert!(!app.report(Report::Hog(Some(hog("Video Tool", 812))), 30.0));
        assert!(app.live(30.0).is_empty());
        app.report(Report::Hog(Some(hog("Browser", 900))), 40.0);
        assert_eq!(app.live(40.5).len(), 1);

        // Ignore leaves the program alone and stays quiet about it.
        click(&mut app, 41.0);
        let [(ignore, _), _] = content::hog_buttons(app.card_rect(45.0));
        press(&mut app, ignore, 45.0);
        assert!(app.take_ui_actions().is_empty(), "nothing is closed");
        app.report(Report::Hog(Some(hog("Browser", 900))), 3600.0);
        assert!(app.live(3600.5).is_empty());
        // When the program calms down by itself, the alert goes too.
        let mut calm = App::new(Demo::None, false);
        calm.report(Report::Hog(Some(hog("Game", 5))), 0.0);
        calm.report(Report::Hog(None), 20.0);
        assert!(calm.live(20.5).is_empty());
    }

    #[test]
    fn joining_a_wifi_network_says_so_once() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        let report =
            |a: &mut App, net: Option<&str>, t: f64| a.report(Report::Connectivity(ConnUpdate::Wifi(wifi(net))), t);
        // The first reading is the baseline: no pop-up for the network it was already on.
        report(&mut app, Some("Home"), 0.0);
        assert!(app.live(0.5).is_empty());
        // The same network again (a refreshed list): nothing.
        report(&mut app, Some("Home"), 1.0);
        assert!(app.live(1.5).is_empty());
        // Off the network, then onto another: "Connected" with its name.
        report(&mut app, None, 2.0);
        assert!(app.live(2.5).is_empty());
        report(&mut app, Some("Cafe Wi-Fi"), 3.0);
        app.tick(3.0);
        assert_eq!(app.presentation(), Compact);
        let shown = texts(&app, 3.5, &mut engine);
        assert!(shown.iter().any(|s| s == "Cafe Wi-Fi") && shown.iter().any(|s| s == "Connected"), "{shown:?}");
        assert_eq!(app.accessibility(3.5).label, "Connected to Cafe Wi-Fi");
        app.tick(3.0 + islet_core::activity::WIFI_SECS + 0.1);
        assert!(app.live(6.5).is_empty(), "it goes after a few seconds");
        // Switched off in Settings, there is no pop-up.
        app.set_prefs(IslandPrefs { wifi_popup: false, ..IslandPrefs::default() });
        report(&mut app, Some("Library"), 10.0);
        assert!(app.live(10.5).is_empty());
    }

    #[test]
    fn focus_rounds_can_hold_pop_ups_until_the_break() {
        let mut app = App::new(Demo::None, false);
        app.set_prefs(IslandPrefs { focus_quiet: true, notifications: true, ..IslandPrefs::default() });
        app.timer_command(TimerCommand::Focus { work: 60.0, brk: 30.0, rounds: 2 }, 0.0);
        app.tick(1.0);
        // A notification during the work round stays out of sight; the timer shows.
        app.report(note("Chat", "Amina", "Are you coming?"), 5.0);
        app.tick(5.0);
        let live = app.live(6.0);
        assert!(live.iter().any(|l| matches!(l, Live::Timer(_))), "the session itself shows");
        assert!(!live.iter().any(|l| matches!(l, Live::Note(_))), "held while working");
        // In the break, pop-ups come through again.
        app.tick(61.0);
        app.report(note("Chat", "Amina", "Never mind"), 62.0);
        assert!(app.live(63.0).iter().any(|l| matches!(l, Live::Note(_))), "the break lets them in");
        // Back at work they are held again; pausing the session lifts it.
        app.tick(91.0);
        app.report(note("Mail", "Invoice", "Due Friday"), 92.0);
        assert!(!app.live(93.0).iter().any(|l| matches!(l, Live::Note(_))));
        app.timer_command(TimerCommand::Pause, 94.0);
        assert!(app.live(94.5).iter().any(|l| matches!(l, Live::Note(_))), "paused: not focusing");

        // With the switch off, nothing is held.
        let mut plain = App::new(Demo::None, false);
        plain.set_prefs(IslandPrefs { notifications: true, ..IslandPrefs::default() });
        plain.timer_command(TimerCommand::Focus { work: 60.0, brk: 30.0, rounds: 2 }, 0.0);
        plain.report(note("Chat", "Amina", "Hi"), 5.0);
        assert!(plain.live(6.0).iter().any(|l| matches!(l, Live::Note(_))));
        // A plain timer never holds anything.
        let mut tea = App::new(Demo::None, false);
        tea.set_prefs(IslandPrefs { focus_quiet: true, notifications: true, ..IslandPrefs::default() });
        tea.timer_command(TimerCommand::Start { secs: 60.0, label: "Tea".into() }, 0.0);
        tea.report(note("Chat", "Amina", "Hi"), 5.0);
        assert!(tea.live(6.0).iter().any(|l| matches!(l, Live::Note(_))));
    }

    #[test]
    fn finished_focus_rounds_build_a_streak() {
        let day = 86_400.0;
        let wall0 = 1_800_000_000.0;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_time(NOW, 0.0);
        app.set_wall(wall0, 0, 0.0);
        // Two rounds of 60 s with a 10 s break.
        app.timer_command(TimerCommand::Focus { work: 60.0, brk: 10.0, rounds: 2 }, 0.0);
        app.tick(30.0);
        assert_eq!(app.take_streak_changes(), None, "half a round is nothing yet");
        app.tick(61.0);
        let s = app.take_streak_changes().expect("a finished round is saved");
        assert_eq!((s.days, s.today, s.rounds), (1, 1, 1));
        app.tick(131.5);
        let s = app.take_streak_changes().expect("the last round counts too");
        assert_eq!((s.days, s.today, s.rounds), (1, 2, 2));
        assert_eq!(app.take_streak_changes(), None, "saved once");

        // A plain timer never counts.
        let mut plain = App::new(Demo::None, false);
        plain.set_wall(wall0, 0, 0.0);
        plain.timer_command(TimerCommand::Start { secs: 5.0, label: "Tea".into() }, 0.0);
        plain.tick(6.0);
        assert_eq!(plain.take_streak_changes(), None);

        // The next day's session shows the streak on its card.
        let mut next = App::new(Demo::None, false);
        next.set_time(NOW, 0.0);
        next.set_streak(s);
        next.set_wall(wall0 + day, 0, 0.0);
        next.timer_command(TimerCommand::Focus { work: 60.0, brk: 10.0, rounds: 2 }, 0.0);
        click(&mut next, 1.0);
        let card = texts(&next, 5.0, &mut engine);
        assert!(card.iter().any(|t| t == "Running"), "one day is not a streak yet: {card:?}");
        next.tick(61.0);
        assert_eq!(next.take_streak_changes().map(|s| s.days), Some(2));
        let card = texts(&next, 65.0, &mut engine);
        assert!(card.iter().any(|t| t == "Running · 2 days in a row"), "{card:?}");
    }

    #[test]
    fn a_meeting_with_a_call_link_gets_a_join_button() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        let wall0 = 1_800_000_000.0;
        let call = "https://meet.google.com/abc-defg-hij";
        let review = islet_core::calendar::CalEvent {
            summary: "Design review".into(),
            link: Some(call.into()),
            ..standup(1_800_001_200)
        };
        // A later meeting has a link too, but it is hours away.
        let later = islet_core::calendar::CalEvent { link: Some(call.into()), ..standup(1_800_020_000) };
        app.set_wall(wall0 + 610.0, 3 * 3600, 610.0);
        app.report(Report::Calendar(Some(vec![review, later])), 610.0);
        app.tick(610.0);
        assert_eq!(app.presentation(), Compact, "ten minutes before: up next");
        click(&mut app, 620.0);
        let card = texts(&app, 625.0, &mut engine);
        assert_eq!(card.iter().filter(|s| *s == "Join").count(), 1, "only the one about to start: {card:?}");
        assert!(app.accessibility(625.0).buttons.iter().any(|(n, _)| n == "Join Design review"));

        // Pressing and sliding off does nothing; a tap opens the call and closes the card.
        let b = content::agenda_join_button(app.card_rect(625.0), 0);
        let (x, y) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, 626.0);
        app.handle(Event::PointerUp { x: x - 150.0, y, button: Button::Primary }, 626.1);
        assert!(app.take_ui_actions().is_empty());
        press(&mut app, b, 627.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Url(call.into())]);
        assert_eq!(app.presentation(), Compact, "the card steps aside for the call");

        // Without a link there is no button.
        let mut plain = App::new(Demo::None, false);
        plain.set_wall(wall0 + 610.0, 3 * 3600, 610.0);
        plain.report(Report::Calendar(Some(vec![standup(1_800_001_200)])), 610.0);
        plain.tick(610.0);
        click(&mut plain, 620.0);
        assert!(!texts(&plain, 625.0, &mut engine).iter().any(|s| s == "Join"));
    }

    fn note(app: &str, summary: &str, body: &str) -> Report {
        Report::Notification(islet_core::activity::Note {
            app: app.into(),
            summary: summary.into(),
            body: body.into(),
            reply: None,
            phone: None,
        })
    }

    fn phone_note(id: &str, reply: bool) -> Report {
        Report::Notification(islet_core::activity::Note {
            app: "WhatsApp · Pixel 8".into(),
            summary: "Sam".into(),
            body: "Lunch?".into(),
            reply: reply.then(|| id.to_string()),
            phone: Some(id.into()),
        })
    }

    #[test]
    fn a_phone_message_can_be_cleared_there_or_answered_in_your_own_words() {
        use islet_core::phone::ToPhone;
        let mut app = App::new(Demo::None, false);
        app.report(phone_note("n3", false), 1.0);
        app.report(phone_note("n4", true), 2.0);
        click(&mut app, 2.5);
        let card = content::below_header(app.content_rect(app.settled_pill()));
        // "Type…" follows the quick replies, and every chip fits in the card.
        let chips = content::quick_reply_chips(card, &app.reply_chips(), true, app.activities.notes().count());
        assert_eq!(chips.len(), 5);
        assert!(chips.iter().all(|r| r.bottom() <= app.settled_pill().bottom() + 0.5), "{chips:?}");
        app.take_ui_actions();
        press(&mut app, chips[4], 3.0);
        assert_eq!(app.take_ui_actions(), vec![UiAction::Settings("reply:n4".into())]);
        // Clear: gone here and on the phone; the older one is next.
        click(&mut app, 4.0);
        let card = content::below_header(app.content_rect(app.settled_pill()));
        press(&mut app, content::notes_clear_button(card), 5.0);
        assert_eq!(app.take_ui_actions(), vec![UiAction::Phone(ToPhone::Dismiss { id: "n4".into() })]);
        assert_eq!(app.activities.notes().next().and_then(|n| n.phone.as_deref()), Some("n3"));
        // The computer's own notifications have nothing to clear on the phone.
        app.report(note("Mail", "Invoice", "Due Friday"), 6.0);
        assert_eq!(app.phone_note(), None);
    }

    #[test]
    fn rewind_keeps_the_last_hour_and_control_centre_opens_it() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.report(phone_note("n9", true), 1.0);
        app.report(Report::Media(Some(song(true))), 2.0);
        app.report(Report::Shared("Pixel 8".into(), "Room 12B".into()), 3.0);
        app.report(Report::PhonePhoto { path: "/tmp/Shot.png".into(), name: "Shot.png".into(), screenshot: true }, 4.0);
        assert_eq!(app.panel, Some(Panel::Shelf), "a photo from the phone lands on the shelf");
        assert_eq!(app.shelf.first().map(|i| i.path.as_str()), Some("/tmp/Shot.png"));
        app.signal(Signal::Escape, 5.0);
        app.report(Report::Media(None), 5.0);
        // The bell at Control Centre's top right opens it.
        click(&mut app, 10.0);
        assert!(matches!(app.open_content(&app.live(10.5)), OpenContent::Clock));
        let bell = content::cc_notes_button(app.content_rect(app.settled_pill()));
        press(&mut app, bell, 11.0);
        assert_eq!(app.panel, Some(Panel::Rewind));
        let words = texts(&app, 12.0, &mut engine);
        for want in ["Rewind", "Shot.png", "Room 12B", "Song", "Sam"] {
            assert!(words.iter().any(|w| w == want), "{want} in {words:?}");
        }
        // Newest first; a tap on the photo opens it.
        let rows = content::list_rows(app.content_rect(app.settled_pill()), 4);
        app.take_ui_actions();
        press(&mut app, rows[0], 13.0);
        assert_eq!(app.take_ui_actions(), vec![UiAction::Path("/tmp/Shot.png".into())]);
        // An hour later it's empty, and scrolling up over the empty island opens it again when there is something.
        app.tick(4000.0);
        assert!(app.rewind.is_empty());
        app.report(Report::Shared("Pixel 8".into(), "Gate 4".into()), 4001.0);
        app.signal(Signal::Escape, 4001.0);
        app.tick(4010.0);
        app.handle(Event::PointerMove { x: centre(&app, 4010.0).0, y: centre(&app, 4010.0).1 }, 4010.0);
        assert!(app.handle(Event::Scroll { dx: 0.0, dy: -1.2 }, 4011.0));
        assert_eq!(app.panel, Some(Panel::Rewind));
        assert!(app.menu_items(4012.0).iter().any(|i| i.action == content::MenuAction::Rewind));
    }

    fn with_phone(app: &mut App, t: f64) {
        let phone = BatteryDevice {
            id: islet_core::phone::PHONE_DEVICE.into(),
            name: "Pixel 8".into(),
            kind: DeviceKind::Phone,
            percent: 80,
            charging: false,
            parts: Vec::new(),
        };
        app.report(Report::DeviceConnected(phone), t);
    }

    fn phone_messages(app: &mut App) -> Vec<islet_core::phone::ToPhone> {
        app.take_ui_actions()
            .into_iter()
            .filter_map(|a| if let UiAction::Phone(m) = a { Some(m) } else { None })
            .collect()
    }

    #[test]
    fn the_desk_remote_hears_what_changes_on_the_computer() {
        use islet_core::phone::ToPhone;
        let mut app = App::new(Demo::None, false);
        app.report(Report::Media(Some(song(true))), 0.0);
        app.tick(1.0);
        assert!(phone_messages(&mut app).is_empty(), "nothing without a phone");
        with_phone(&mut app, 2.0);
        app.tick(3.0);
        let sent = phone_messages(&mut app);
        assert!(matches!(&sent[..], [ToPhone::Desk(d)] if d.music == "Song" && d.playing), "{sent:?}");
        app.tick(4.0);
        assert!(phone_messages(&mut app).is_empty(), "nothing new, nothing sent");
        app.timer_command(TimerCommand::Start { secs: 600.0, label: "Tea".into() }, 5.0);
        app.tick(5.5);
        assert!(
            matches!(&phone_messages(&mut app)[..], [ToPhone::Desk(d)] if d.timer_running && d.timer_left == 600.0)
        );
        app.tick(70.0);
        assert_eq!(phone_messages(&mut app).len(), 1, "once a minute anyway");
    }

    #[test]
    fn leaving_and_coming_back_hands_things_over() {
        use islet_core::phone::{Handoff, ToPhone};
        let mut app = App::new(Demo::None, false);
        with_phone(&mut app, 0.0);
        app.timer_command(TimerCommand::Start { secs: 900.0, label: "Focus".into() }, 0.0);
        app.tick(1.0);
        app.take_ui_actions();
        // Away: the phone gets the timer to carry on with.
        app.report(Report::Away(true), 100.0);
        let sent = phone_messages(&mut app);
        assert!(
            matches!(&sent[..], [ToPhone::Handoff(h)] if h.timer_running && (h.timer_left - 800.0).abs() < 1.0),
            "{sent:?}"
        );
        // Meanwhile the phone put down a song and a page; back here, they're offered.
        let from_phone = Handoff {
            song: "Song".into(),
            artist: "Band".into(),
            link: "https://example.com/a".into(),
            ..Handoff::default()
        };
        app.report(Report::PhoneHandoff(from_phone), 300.0);
        assert!(app.report(Report::Away(false), 400.0));
        assert_eq!(app.panel, Some(Panel::Pickup));
        assert_eq!(app.pickup_rows().len(), 2);
        let rows = content::list_rows(app.content_rect(app.settled_pill()), 2);
        press(&mut app, rows[1], 401.0);
        assert_eq!(app.take_ui_actions(), vec![UiAction::Url("https://example.com/a".into())]);
        // An old offer, or one from before you left, isn't shown.
        app.report(Report::Away(true), 500.0);
        app.report(Report::Away(false), 600.0);
        assert_ne!(app.panel, Some(Panel::Pickup));
    }

    /// Rewind on the laptop island, for visual review:
    /// `ISLET_REWIND_SHEET=/path/out.png cargo test -p islet rewind_sheet`
    #[test]
    fn rewind_sheet() {
        let Some(out) = std::env::var_os("ISLET_REWIND_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let mut a = App::new(Demo::None, false);
        a.set_time(NOW, 0.0);
        a.report(phone_note("n1", true), 0.0);
        a.report(
            Report::Media(Some(MediaInfo {
                title: "Midnight Drive".into(),
                artist: "The Example Band".into(),
                ..song(true)
            })),
            300.0,
        );
        a.report(Report::Media(None), 301.0);
        a.report(Report::Shared("Pixel 8".into(), "Room 12B, second floor".into()), 600.0);
        a.report(Report::PhoneCall(Some(ringing_call())), 900.0);
        a.report(Report::PhoneCall(None), 905.0);
        a.report(
            Report::PhonePhoto {
                path: "/tmp/Screenshot_0412.jpg".into(),
                name: "Screenshot_0412.jpg".into(),
                screenshot: true,
            },
            1200.0,
        );
        a.signal(Signal::Escape, 1201.0);
        a.open_rewind(1500.0);
        let t = 1504.0;
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut cell = Pixmap::new(cw, ch).unwrap();
        let frame = a.frame(t);
        islet_render::draw(&mut cell, &frame, 1.0);
        let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
        let els = a.elements(t, &mut engine);
        islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
        let mut sheet = Pixmap::new(cw, ch).unwrap();
        sheet.fill(Color::from_rgba8(60, 62, 72, 255));
        sheet.draw_pixmap(0, 0, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        sheet.save_png(out).unwrap();
    }

    #[test]
    fn the_phones_desk_remote_presses_the_computers_buttons() {
        let mut app = App::new(Demo::None, false);
        app.report(Report::Media(Some(song(true))), 0.0);
        app.take_commands();
        app.report(Report::PhoneRemote("next".into()), 1.0);
        assert_eq!(app.take_commands(), [MediaCommand::Next]);
        app.report(Report::PhoneRemote("rm -rf".into()), 1.5);
        assert!(app.take_commands().is_empty(), "anything else does nothing");
        // Mute works during a call on the computer.
        app.report(
            Report::Privacy(islet_core::activity::Privacy { mic: Some(vec!["Zoom".into()]), ..Default::default() }),
            2.0,
        );
        app.tick(6.0);
        app.take_mic_commands();
        app.report(Report::PhoneRemote("mute".into()), 6.5);
        assert_eq!(app.take_mic_commands(), [MicCommand::Set(true)]);
    }

    fn ringing_call() -> islet_core::activity::PhoneCall {
        islet_core::activity::PhoneCall {
            name: "Amina Nakato".into(),
            phone: "Galaxy S24".into(),
            app: "Phone".into(),
            ringing: true,
            elapsed: 0.0,
            answer: true,
            decline: true,
            hang_up: false,
        }
    }

    #[test]
    fn a_call_on_the_phone_opens_the_island_and_its_buttons_reach_the_phone() {
        use islet_core::activity::{CallButton, PhoneCall};
        use islet_core::phone::ToPhone;
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.report(Report::Media(Some(song(true))), 0.0);
        app.tick(1.0);
        app.report(Report::PhoneCall(Some(ringing_call())), 2.0);
        assert!(app.island.presentation().is_open(), "a ringing call opens the island by itself");
        let words = texts(&app, 3.0, &mut engine);
        for want in ["Amina Nakato", "Calling · Galaxy S24", "A"] {
            assert!(words.iter().any(|w| w == want), "{want} in {words:?}");
        }
        let buttons = content::phone_call_buttons(app.card_rect(3.0), &ringing_call());
        assert_eq!(buttons.iter().map(|(_, b)| *b).collect::<Vec<_>>(), [CallButton::Answer, CallButton::Decline]);
        app.take_ui_actions();
        press(&mut app, buttons[0].0, 3.0);
        assert_eq!(app.take_ui_actions(), vec![UiAction::Phone(ToPhone::Call { r#do: "answer".into() })]);
        assert!(app.island.presentation().is_open(), "pressing a button doesn't close the card");

        // Answered: hang up instead, and the card steps back after a moment.
        let on = PhoneCall { ringing: false, elapsed: 1.0, hang_up: true, ..ringing_call() };
        app.report(Report::PhoneCall(Some(on.clone())), 4.0);
        let words = texts(&app, 4.0, &mut engine);
        assert!(words.iter().any(|w| w == "0:01 · Galaxy S24"), "{words:?}");
        let buttons = content::phone_call_buttons(app.card_rect(4.0), &on);
        assert_eq!(buttons.iter().map(|(_, b)| *b).collect::<Vec<_>>(), [CallButton::HangUp]);
        app.tick(4.0 + islet_core::island::AUTO_COLLAPSE_SECS + 0.5);
        assert!(!app.island.presentation().is_open());
        // With music playing too, the call keeps the pill and the music buds off.
        assert_eq!(app.presentation(), Minimal);
        let handset = app
            .elements(12.0, &mut engine)
            .iter()
            .any(|e| matches!(e, Element::Icon { icon: Icon::Handset(false), .. }));
        assert!(handset);
        assert!(app.accessibility(12.0).label.contains("On a call with Amina Nakato"));

        // It ends: the music is back.
        app.report(Report::PhoneCall(None), 13.0);
        assert!(matches!(app.live(13.0).first(), Some(Live::Media(_))));
    }

    #[test]
    fn a_call_that_ends_while_ringing_closes_its_card() {
        let mut app = App::new(Demo::None, false);
        app.set_prefs(IslandPrefs { calls: false, ..IslandPrefs::default() });
        app.report(Report::PhoneCall(Some(ringing_call())), 1.0);
        assert!(app.island.presentation().is_open(), "the phone's calls show even with the microphone call off");
        app.report(Report::PhoneCall(None), 3.0);
        assert!(!app.island.presentation().is_open());
        // A notification with no buttons to press says where to answer.
        let mut engine = TextEngine::new();
        let bare = islet_core::activity::PhoneCall { answer: false, decline: false, ..ringing_call() };
        app.report(Report::PhoneCall(Some(bare)), 4.0);
        assert!(texts(&app, 5.0, &mut engine).iter().any(|w| w == "Answer on your phone"));
    }

    /// A phone call on the laptop island, for visual review:
    /// `ISLET_CALL_SHEET=/path/out.png cargo test -p islet call_sheet`
    #[test]
    fn call_sheet() {
        let Some(out) = std::env::var_os("ISLET_CALL_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let on = islet_core::activity::PhoneCall { ringing: false, elapsed: 83.0, hang_up: true, ..ringing_call() };
        // (call, open?, crop height)
        let cells = [(ringing_call(), true, 170u32), (on.clone(), true, 170), (on, false, 60)];
        let cw = WINDOW.0 as u32;
        let mut sheet = Pixmap::new(cw, cells.iter().map(|c| c.2).sum()).unwrap();
        sheet.fill(Color::from_rgba8(60, 62, 72, 255));
        let mut y = 0;
        for (call, open, h) in cells {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            let ringing = call.ringing;
            a.report(Report::PhoneCall(Some(call)), 0.0);
            if !open {
                a.signal(Signal::Escape, 0.0);
            } else if !ringing {
                click(&mut a, 0.5);
            }
            let t = 5.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(0, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            y += h as i32;
        }
        sheet.save_png(out).unwrap();
    }

    fn card_hud_app() -> App {
        let mut app = App::new(Demo::None, false);
        app.set_prefs(IslandPrefs { hud_style: "card".into(), ..IslandPrefs::default() });
        app
    }

    #[test]
    fn the_tall_volume_card_drags_and_never_opens_the_island() {
        let mut engine = TextEngine::new();
        let mut app = card_hud_app();
        app.report(Report::Media(Some(song(true))), 0.0);
        app.report(Report::Hud(Hud::Volume { level: 0.4, muted: false }), 1.0);
        app.tick(1.0);
        assert_eq!(app.presentation(), Compact, "the card shows on its own, the music waits");
        let r = app.pill_rect(2.0);
        assert!((r.w - content::HUD_CARD_W).abs() < 1.0 && (r.h - content::HUD_CARD_H).abs() < 1.0, "{r:?}");
        let words = texts(&app, 2.0, &mut engine);
        assert!(words.iter().any(|w| w == "Volume") && words.iter().any(|w| w == "40%"), "{words:?}");

        // Drag from the middle of the slider to its top: full volume.
        let s = content::hud_card_slider(app.settled_pill());
        let x = s.x + s.w / 2.0;
        app.handle(Event::PointerDown { x, y: s.y + s.h / 2.0, button: Button::Primary }, 2.0);
        assert!((app.take_volume().unwrap() - 0.5).abs() < 0.02);
        app.handle(Event::PointerMove { x, y: s.y - 20.0 }, 2.5);
        app.handle(Event::PointerUp { x, y: s.y - 20.0, button: Button::Primary }, 3.0);
        assert_eq!(app.take_volume(), Some(1.0));
        assert!(texts(&app, 3.0, &mut engine).iter().any(|w| w == "100%"));
        app.tick(3.1);
        assert_eq!(app.presentation(), Compact, "a press on the card doesn't open the island");
        // The computer reports its new volume: no second pop-up, and the
        // card goes after its moment, giving the music back its place.
        app.report(Report::Hud(Hud::Volume { level: 1.0, muted: false }), 3.2);
        app.tick(3.0 + 1.7);
        assert_eq!(app.presentation(), Compact);
        assert!(matches!(app.live(4.7).first(), Some(Live::Media(_))));
        assert!(app.pill_rect(9.0).h < 60.0);
    }

    #[test]
    fn the_tall_brightness_card_sets_the_screen_when_let_go() {
        let mut app = card_hud_app();
        app.report(Report::Hud(Hud::Brightness(0.7)), 1.0);
        app.tick(1.0);
        let s = content::hud_card_slider(app.settled_pill());
        let x = s.x + s.w / 2.0;
        app.handle(Event::PointerDown { x, y: s.bottom() - 1.0, button: Button::Primary }, 2.0);
        assert_eq!(app.take_brightness(), None, "not while it's held");
        app.handle(Event::PointerUp { x, y: s.bottom() + 30.0, button: Button::Primary }, 2.4);
        assert_eq!(app.take_brightness(), Some(0.05), "never all the way to black");
        // The bar style is as before: a pill-sized pop-up.
        let mut bar = App::new(Demo::None, false);
        bar.report(Report::Hud(Hud::Brightness(0.7)), 1.0);
        bar.tick(1.0);
        assert!(bar.pill_rect(2.0).h < 60.0);
    }

    /// The tall volume and brightness cards, for visual review:
    /// `ISLET_HUD_CARD_SHEET=/path/out.png cargo test -p islet hud_card_sheet`
    #[test]
    fn hud_card_sheet() {
        let Some(out) = std::env::var_os("ISLET_HUD_CARD_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let huds = [Hud::Volume { level: 0.62, muted: false }, Hud::Brightness(0.35)];
        let cw = 180u32;
        let mut sheet = Pixmap::new(cw * 2, WINDOW.1 as u32).unwrap();
        sheet.fill(Color::from_rgba8(60, 62, 72, 255));
        for (i, hud) in huds.into_iter().enumerate() {
            let mut a = card_hud_app();
            a.set_time(NOW, 0.0);
            a.report(Report::Hud(hud), 0.0);
            a.tick(0.0);
            let t = 1.0;
            let mut cell = Pixmap::new(WINDOW.0 as u32, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, WINDOW.0 as u32, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let left = ((WINDOW.0 as u32 - cw) / 2) as i32;
            let part = Pixmap::from_vec(
                (0..WINDOW.1 as u32)
                    .flat_map(|y| {
                        let row = (y * WINDOW.0 as u32 + left as u32) as usize * 4;
                        cell.data()[row..row + cw as usize * 4].to_vec()
                    })
                    .collect(),
                tiny_skia::IntSize::from_wh(cw, WINDOW.1 as u32).unwrap(),
            )
            .unwrap();
            sheet.draw_pixmap(
                (i as u32 * cw) as i32,
                0,
                part.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    #[test]
    fn a_notification_springs_out_of_the_pill_and_calm_does_not_bounce() {
        // The widest the pill gets while a notification arrives, and its settled width.
        let widest = |motion: &str| {
            let mut app = App::new(Demo::None, false);
            app.set_prefs(IslandPrefs { notifications: true, motion: motion.into(), ..IslandPrefs::default() });
            app.report(note("Chat", "Amina", "See you at 5"), 1.0);
            app.tick(1.0);
            assert_eq!(app.presentation(), Compact);
            let most = (0..200).map(|i| app.pill_rect(1.0 + i as f64 * 0.01).w).fold(0.0, f64::max);
            (most, app.pill_rect(4.0).w)
        };
        let (most, end) = widest("normal");
        assert!(most > end + 2.0, "a small bounce past its width: {most} vs {end}");
        assert!(most < end * 1.12, "but small: {most} vs {end}");
        let (bouncy, _) = widest("bouncy");
        assert!(bouncy > most, "bouncy goes further: {bouncy} vs {most}");
        let (calm, end) = widest("calm");
        assert!(calm <= end + 0.01, "calm never goes past: {calm} vs {end}");
    }

    #[test]
    fn notifications_peek_and_list() {
        use islet_core::activity::NOTE_SECS;
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.report(note("Chat", "Amina", "See you at 5"), 0.0);
        app.report(note("Mail", "Invoice #42", "Due Friday"), 1.0);
        app.tick(1.0);
        assert_eq!(app.presentation(), Compact);
        assert!(texts(&app, 2.0, &mut engine).iter().any(|s| s == "Invoice #42"), "the newest shows");
        click(&mut app, 2.0);
        let card = texts(&app, 6.0, &mut engine);
        assert!(card.iter().any(|s| s == "Notifications") && card.iter().any(|s| s == "See you at 5"), "{card:?}");
        app.handle(Event::Key(Key::Escape), 6.1);
        app.tick(1.0 + NOTE_SECS + 0.1);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn files_dropped_on_the_island_land_on_the_shelf() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        let (x, y) = centre(&app, 0.0);
        assert!(app.handle(Event::DragOver { x, y }, 0.0));
        assert_eq!(app.presentation(), Expanded, "a drag over the island opens the shelf");
        assert!(texts(&app, 4.0, &mut engine).iter().any(|s| s == "Drop to keep here"));
        app.drop_files(vec![("/home/a/Report final.pdf".into(), false), ("/home/a/Photos".into(), true)], 4.0);
        assert_eq!(app.take_shelf_changes().map(|v| v.len()), Some(2), "saved");
        let shown = texts(&app, 6.0, &mut engine);
        assert!(shown.iter().any(|s| s == "Report final.pdf") && shown.iter().any(|s| s == "Photos"), "{shown:?}");

        // Tap a file to open it; × removes it.
        let rows = content::list_rows(app.content_rect(app.pill_rect(6.0)), 2);
        press(&mut app, Rect::new(rows[0].x, rows[0].y, 100.0, rows[0].h), 6.0);
        assert_eq!(app.take_ui_actions(), [UiAction::Path("/home/a/Report final.pdf".into())]);
        press(&mut app, Rect::new(rows[1].right() - 30.0, rows[1].y, 20.0, rows[1].h), 7.0);
        assert_eq!(app.take_shelf_changes().map(|v| v.len()), Some(1));

        // Pressing a file and pulling it away drags it out instead.
        let (rx, ry) = (rows[0].x + 40.0, rows[0].y + rows[0].h / 2.0);
        app.handle(Event::PointerDown { x: rx, y: ry, button: Button::Primary }, 7.5);
        app.handle(Event::PointerMove { x: rx + 2.0, y: ry + 1.0 }, 7.55);
        assert!(app.take_ui_actions().is_empty(), "a small wobble is still a tap");
        app.handle(Event::PointerMove { x: rx + 2.0, y: ry + 30.0 }, 7.6);
        assert_eq!(app.take_ui_actions(), [UiAction::DragOut(vec!["/home/a/Report final.pdf".into()])]);
        app.handle(Event::PointerUp { x: rx, y: ry + 30.0, button: Button::Primary }, 7.7);
        assert!(app.take_ui_actions().is_empty(), "letting go doesn't open it too");
        app.handle(Event::PointerLeave, 7.8);

        // A drag that leaves again closes what it opened.
        app.handle(Event::Key(Key::Escape), 8.0);
        app.tick(8.0 + AUTO_COLLAPSE_SECS);
        let (x, y) = centre(&app, 20.0);
        app.handle(Event::DragOver { x, y }, 20.0);
        app.handle(Event::DragLeave, 21.0);
        assert_eq!(app.presentation(), Idle);
    }

    #[test]
    fn hidden_apps_dont_reach_the_island() {
        let mut app = App::new(Demo::None, false);
        let mut p = app.prefs().clone();
        p.media_exclude = vec!["Player".into()];
        app.set_prefs(p);
        app.report(Report::Media(Some(song(true))), 0.0);
        app.tick(0.0);
        assert_eq!(app.presentation(), Idle, "{:?}", song(true).app_name);
    }

    #[test]
    fn screen_readers_hear_what_shows_and_can_press_buttons() {
        let mut app = App::new(Demo::None, false);
        app.report(Report::Media(Some(song(true))), 0.0);
        app.tick(0.0);
        let a = app.accessibility(1.0);
        assert!(a.label.starts_with("Now playing: "), "{}", a.label);
        assert!(!a.expanded && a.buttons.is_empty());
        assert!(app.a11y_press(None, 1.0), "pressing the island opens it");
        let a = app.accessibility(5.0);
        let names: Vec<&str> = a.buttons.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Control Centre", "Previous", "Pause", "Next"]);
        app.a11y_press(Some(2), 5.0);
        assert_eq!(app.take_commands(), [MediaCommand::PlayPause]);
    }

    #[test]
    fn idle_island_shows_no_clock_and_never_wakes_for_it() {
        let mut app = App::new(Demo::None, false);
        app.set_prefs(IslandPrefs { idle_clock: false, ..IslandPrefs::default() });
        assert!(!app.set_time(NOW, 0.0), "nothing to redraw while idle");
        let mut engine = TextEngine::new();
        assert!(app.elements(0.0, &mut engine).is_empty());
        assert_eq!(app.next_timer(0.0), None, "zero wakeups when idle");
        assert_eq!(app.frame_interval(0.0), None);
    }

    #[test]
    fn the_empty_island_shows_the_time_and_ticks_once_a_minute() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        assert!(app.set_time(NOW, 0.0), "the time is on the empty pill by default");
        assert_eq!(texts(&app, 0.0, &mut engine), ["14:05"]);
        let wake = app.next_timer(0.0).expect("it wakes for the next minute");
        assert!((wake - 18.0).abs() < 1e-6, "{wake}");
        assert_eq!(app.frame_interval(0.0), None, "and draws nothing in between");
        assert!(app.accessibility(0.0).label.contains("14:05"));
        app.set_clock_style(false);
        assert_eq!(texts(&app, 0.0, &mut engine), ["2:05", "PM"]);

        // Music takes its place; the time comes back when it's gone.
        app.report(Report::Media(Some(song(true))), 1.0);
        assert!(!texts(&app, 4.0, &mut engine).iter().any(|s| s.contains(":05")));
        // Hover-only mode hides it with the pill, and then it doesn't wake.
        let mut hidden = App::new(Demo::None, false);
        hidden.set_prefs(IslandPrefs { auto_hide: true, ..IslandPrefs::default() });
        hidden.set_time(NOW, 0.0);
        hidden.tick(0.0);
        assert!(texts(&hidden, 3.0, &mut engine).is_empty());
        assert_eq!(hidden.next_timer(3.0), None);
    }

    #[test]
    fn open_island_shows_the_clock_and_ticks_each_minute() {
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        let mut engine = TextEngine::new();
        assert_eq!(
            texts(&app, 5.0, &mut engine),
            ["14:05", "Wednesday, 4 November", "5 min", "Timer", "Wi-Fi", "Bluetooth"]
        );
        assert!((app.next_timer(5.0).unwrap() - 18.0).abs() < 1e-9, "wakes at the next minute");
        let later = LocalTime { minute: 6, second: 0, ..NOW };
        assert!(app.set_time(later, 23.0), "a new minute redraws");
        assert!(!app.set_time(LocalTime { second: 1, ..later }, 24.0), "seconds alone don't");
        app.set_clock_style(false);
        assert_eq!(&texts(&app, 25.0, &mut engine)[..2], ["2:06", "PM"]);
    }

    #[test]
    fn content_fades_out_before_the_pill_is_small() {
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        click(&mut app, 5.0);
        let gone = (0..400).map(|i| 5.0 + i as f64 * 0.005).find(|&t| app.expanded_opacity(t) == 0.0).unwrap();
        let h = app.pill_rect(gone).h;
        assert!(h > 55.0, "content was still visible until the pill was {h} px tall");
    }

    #[test]
    fn idle_without_demo_has_no_timers_or_animation() {
        let app = App::new(Demo::None, false);
        assert!(!app.animating(0.0));
        assert_eq!(app.next_timer(0.0), None);
    }

    #[test]
    fn performance_modes_and_power_saver_stills_the_island() {
        use islet_core::limits::{FULL, LIGHT, SAVER};
        // Light (and "auto" on a low-end computer): a waveform at 30 fps.
        let mut app = App::new(Demo::None, false);
        app.set_low_end(true);
        app.report(Report::Media(Some(song(true))), 0.0);
        assert_eq!(app.limits(), LIGHT);
        assert_eq!(app.frame_interval(5.0), Some(WAVE_FRAME));
        app.set_low_end(false);
        app.set_prefs(IslandPrefs { performance: "light".into(), ..IslandPrefs::default() });
        assert_eq!(app.limits(), LIGHT, "chosen by hand");

        // Full (the usual "auto"): no limits, and the waveform moves at 60 fps.
        app.set_prefs(IslandPrefs { clipboard: true, ..IslandPrefs::default() });
        assert_eq!(app.limits(), FULL);
        assert_eq!(app.frame_interval(5.0), Some(FRAME));
        for i in 0..(LIGHT.clipboard_items + 30) {
            app.report(Report::Clipboard(islet_core::clipboard::Clip::Text(format!("copy {i}")), None), 5.0);
        }
        assert_eq!(app.clip.len(), LIGHT.clipboard_items + 30, "history runs past the light cap");
        let files: Vec<(String, bool)> = (0..LIGHT.shelf + 8).map(|i| (format!("/tmp/f{i}"), false)).collect();
        let mut shelf = App::new(Demo::None, false);
        shelf.set_prefs(IslandPrefs { performance: "light".into(), ..IslandPrefs::default() });
        shelf.drop_files(files.clone(), 6.0);
        assert_eq!(shelf.shelf.len(), LIGHT.shelf, "the light shelf is full at twelve");
        shelf.set_prefs(IslandPrefs::default());
        shelf.drop_files(files, 7.0);
        assert_eq!(shelf.shelf.len(), LIGHT.shelf + 8, "in Full all twenty fit");
        // Power saver never drops a file that is already there.
        shelf.set_prefs(IslandPrefs { performance: "saver".into(), ..IslandPrefs::default() });
        shelf.drop_files(vec![("/tmp/one-more".into(), false)], 8.0);
        assert_eq!(shelf.shelf.len(), LIGHT.shelf + 9);

        // Power saver: the light limits again, and nothing moves by itself.
        app.set_prefs(IslandPrefs { performance: "saver".into(), clipboard: true, ..IslandPrefs::default() });
        assert_eq!(app.limits(), SAVER);
        assert_eq!(app.presentation(), Compact);
        assert_eq!(app.frame_interval(20.0), None, "a still waveform wakes nothing");
        let mut engine = TextEngine::new();
        let bars = |app: &App, t: f64, engine: &mut TextEngine| -> Vec<f32> {
            app.elements(t, engine)
                .iter()
                .filter_map(|e| if let Element::Bar { h, .. } = e { Some(*h) } else { None })
                .collect()
        };
        let still = bars(&app, 20.0, &mut engine);
        assert_eq!(still.len(), 4);
        assert_eq!(still, bars(&app, 20.7, &mut engine), "the bars hold their shape");
        assert!(still.iter().any(|h| *h > 4.0), "and still look like music playing");
        // The open music card keeps its progress bar moving, once a second.
        click(&mut app, 21.0);
        assert_eq!(app.frame_interval(30.0), Some(SAVER_TICK));
        // Leaving Power saver brings the motion back.
        app.set_prefs(IslandPrefs::default());
        assert_eq!(app.frame_interval(30.0), Some(FRAME));
        assert_ne!(bars(&app, 30.0, &mut engine), bars(&app, 30.7, &mut engine));
    }

    #[test]
    fn reduced_motion_snaps() {
        let mut app = App::new(Demo::None, true);
        click(&mut app, 0.0);
        assert!(!app.animating(0.05));
        assert_eq!(app.pill_rect(0.05).w, 372.0);
    }

    #[test]
    fn demos_drive_the_state_machine() {
        let mut toggle = App::new(Demo::Toggle, false);
        assert!(toggle.tick(1.2));
        assert_eq!(toggle.presentation(), Expanded);
        let mut tour = App::new(Demo::Tour, false);
        let mut seen = std::collections::HashSet::new();
        for i in 1..=10 {
            tour.tick(i as f64 * 1.6);
            seen.insert(tour.presentation());
        }
        for p in [Compact, Minimal, Expanded, Large, Idle, Peek] {
            assert!(seen.contains(&p), "tour never showed {p:?}");
        }
    }

    #[test]
    fn input_region_covers_both_ends_and_is_stable_while_animating() {
        let mut app = App::new(Demo::None, false);
        click(&mut app, 0.0);
        let region = app.input_region(0.06);
        assert!(region.w >= 372.0 && region.h >= CLOCK_H);
        assert_eq!(region, app.input_region(0.2));
        assert!(app.input_region(10.0).w < 380.0);
    }

    #[test]
    fn notch_mode_hides_idle_in_the_notch_and_keeps_content_beside_or_below_it() {
        let mut app = App::new(Demo::None, false);
        let mut engine = TextEngine::new();
        app.set_notch(Some((200.0, 32.0)), 0.0);
        let idle = app.pill_rect(0.0);
        assert_eq!((idle.w, idle.h), (200.0, 32.0), "idle is exactly the notch");
        assert!(app.frame(0.0).flat_top);

        app.report(Report::Media(Some(song(true))), 0.0);
        let p = app.pill_rect(5.0);
        let notch_left = (WINDOW.0 - 200.0) / 2.0;
        let art = app.elements(5.0, &mut engine).into_iter().find_map(|e| match e {
            Element::Art { x, size, .. } => Some((x as f64, size as f64)),
            _ => None,
        });
        let (ax, asize) = art.expect("album art in compact");
        assert!(ax + asize <= notch_left, "art sits left of the notch, not under it");
        assert!(p.w >= 200.0 + 2.0 * NOTCH_SIDE);

        click(&mut app, 5.0);
        let t = 10.0;
        let card = app.pill_rect(t);
        assert!(
            (card.h - (MEDIA_H + content::CARD_HEADER_H + 32.0)).abs() < 0.01,
            "the card grows by the notch height"
        );
        let (r, _) = content::media_controls(app.card_rect(t), false)[0];
        assert!(r.y >= card.y + 32.0 + content::CARD_HEADER_H, "controls are below the notch and header");
        assert!(content::home_button(app.content_rect(card)).y >= card.y + 32.0, "so is Control Centre's button");
    }

    #[test]
    fn every_state_fits_the_window_with_overshoot() {
        for p in [Idle, Peek, Compact, Minimal, Expanded, Large] {
            let (w, h, _) = target_size(p, None);
            let w = if p == Compact { content::COMPACT_BATTERY_W } else { w };
            let extra = if p == Minimal { MINIMAL_GAP + MINIMAL_CIRCLE } else { 0.0 };
            assert!((w + extra) * 1.03 <= WINDOW.0 && h * 1.03 + TOP_GAP <= WINDOW.1, "{p:?}");
        }
        // The tallest cards: a full device list with its footer, and Now
        // Playing with its header and lyrics; the widest bar: lyrics.
        let tallest = [
            content::list_height(content::MAX_ROWS, true),
            MEDIA_H + content::CARD_HEADER_H + content::CARD_LYRICS_H,
            CLOCK_H,
        ];
        for h in tallest {
            assert!(h + (h - 37.0) * 0.03 <= WINDOW.1, "a {h} px card is cut off");
        }
        assert!(content::COMPACT_LYRICS_W * 1.03 <= WINDOW.0);
    }

    fn bt_list(powered: bool) -> Report {
        use islet_core::connectivity::{BtDevice, BtState};
        let devices = (0..5)
            .map(|i| BtDevice {
                id: format!("d{i}"),
                name: format!("Device {i}"),
                kind: DeviceKind::Mouse,
                connected: false,
            })
            .collect();
        let bt = BtState { available: true, powered, devices, can_connect: false, note: Some("note".into()) };
        Report::Connectivity(ConnUpdate::Bluetooth(bt))
    }

    #[test]
    fn the_radio_switch_flips_at_once_and_follows_the_real_state() {
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.report(bt_list(true), 0.0);
        click(&mut app, 0.0);
        let cr = app.content_rect(app.pill_rect(5.0));
        press(&mut app, content::clock_chips(cr, ClockRow::default())[1].0, 5.0);
        app.take_conn_commands();
        // Five devices and the footer: four rows show, the card fits the
        // window, and scrolling reaches the fifth.
        let card = app.pill_rect(9.0);
        assert!(card.bottom() + 1.0 <= WINDOW.1, "{card:?}");
        assert!(content::list_footer(app.content_rect(card), 4).bottom() <= card.bottom() - 10.0);
        let mut engine = TextEngine::new();
        assert!(!texts(&app, 9.0, &mut engine).iter().any(|s| s == "Device 4"));
        assert!(app.handle(Event::PointerMove { x: card.x + 60.0, y: card.y + 100.0 }, 9.0) || app.hovered);
        assert!(app.handle(Event::Scroll { dx: 0.0, dy: 1.0 }, 9.0));
        assert!(!app.handle(Event::Scroll { dx: 0.0, dy: 1.0 }, 9.1), "already at the end");
        let shown = texts(&app, 9.2, &mut engine);
        assert!(shown.iter().any(|s| s == "Device 4") && !shown.iter().any(|s| s == "Device 0"));
        // A tap on the last row picks the fifth device.
        let last = content::list_rows(app.content_rect(card), 4)[3];
        assert_eq!(app.conn_hit_at(last.x + 20.0, last.y + 10.0, 9.2), Some(ConnHit::Row(4)));
        app.handle(Event::Scroll { dx: 0.0, dy: -1.0 }, 9.3);

        // A tap a little beside the switch still counts, and it flips at once.
        let sw = content::power_switch(app.content_rect(card));
        press(&mut app, Rect::new(sw.x - 8.0, sw.y - 6.0, 4.0, 4.0), 9.0);
        assert_eq!(app.take_conn_commands(), [ConnCommand::SetPower(Radio::Bluetooth, false)]);
        assert!(!app.activities.connectivity().bt.powered, "off straight away");
        // The OS refused: the real state puts it back.
        app.report(bt_list(true), 9.5);
        assert!(app.activities.connectivity().bt.powered);
    }

    #[test]
    fn buttons_work_while_the_card_is_still_settling() {
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.report(Report::Media(Some(song(true))), 0.0);
        click(&mut app, 1.0);
        let t = 1.35; // the card is still growing
        assert!(app.animating(t));
        let r = content::home_button(app.content_rect(app.settled_pill()));
        press(&mut app, r, t);
        assert_eq!(app.presentation(), Expanded, "the tap didn't close the island");
        assert!((app.pill_rect(t + 4.0).h - CLOCK_H).abs() < 0.01, "it opened Control Centre");
    }

    /// Shelf views for visual review:
    /// `ISLET_SHELF_SHEET=/path/out.png cargo test -p islet shelf_sheet`
    #[test]
    fn shelf_sheet() {
        let Some(out) = std::env::var_os("ISLET_SHELF_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let mut dragging = App::new(Demo::None, false);
        let (x, y) = centre(&dragging, 0.0);
        dragging.handle(Event::DragOver { x, y }, 0.0);
        let mut full = App::new(Demo::None, false);
        full.drop_files(
            vec![
                ("/home/a/Report final.pdf".into(), false),
                ("/home/a/Photos/Kampala trip".into(), true),
                ("/home/a/island-motion.mov".into(), false),
            ],
            0.0,
        );
        let mut clock = App::new(Demo::None, false);
        clock.set_shelf(full.shelf.clone());
        clock.set_time(NOW, 0.0);
        click(&mut clock, 0.0);
        let apps = [dragging, full, clock];
        let (cw, ch) = (WINDOW.0 as u32, 230u32);
        let mut sheet = Pixmap::new(cw * 3, ch).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let t = 4.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(
                i as i32 * cw as i32,
                0,
                cell.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    fn open_system_panel(app: &mut App, t: f64) {
        app.set_time(NOW, t);
        click(app, t);
        let cr = app.content_rect(app.pill_rect(t + 4.0));
        let (r, _) =
            content::clock_chips(cr, ClockRow::default()).into_iter().find(|(_, p)| *p == Panel::System).unwrap();
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        app.handle(Event::PointerMove { x, y }, t + 4.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, t + 4.0);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, t + 4.05);
    }

    /// Where a frame's time goes during expand/collapse at 2× (Retina):
    /// Per-frame cost with music and a long song's lyrics, in the bar and on
    /// the card: `cargo test --release -p islet lyrics_frame_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn lyrics_frame_cost() {
        use std::time::Instant;
        let scale = 2.0f32;
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        app.set_prefs(lyrics_on());
        app.report(Report::Media(Some(MediaInfo { position: Some(0.0), duration: Some(240.0), ..song(true) })), 0.0);
        let lrc: String = (0..80)
            .map(|i| format!("[{:02}:{:02}.00]This is lyric line number {i} of the song\n", i * 3 / 60, i * 3 % 60))
            .collect();
        let key = app.lyrics_wanted().unwrap().key();
        app.report(Report::Lyrics(key, Some(Arc::new(islet_core::lyrics::parse_lrc(&lrc)))), 0.0);
        let (w, h) = ((WINDOW.0 * 2.0) as u32, (WINDOW.1 * 2.0) as u32);
        let mut pixmap = tiny_skia::Pixmap::new(w, h).unwrap();
        let mut out = vec![0u8; (w * h * 4) as usize];
        for (name, open) in [("bar", false), ("card", true)] {
            if open {
                click(&mut app, 30.0);
            }
            let (mut els_t, mut paint_t, mut n) = (0.0, 0.0, 0);
            for i in 0..600 {
                let t = 31.0 + i as f64 / 60.0;
                let frame = app.frame(t);
                islet_render::draw(&mut pixmap, &frame, scale);
                let a = Instant::now();
                let els = app.elements(t, &mut engine);
                let clip = islet_render::elements::needs_clip(&frame, &els, &mut engine)
                    .then(|| islet_render::clip_mask(&frame, w, h, scale))
                    .flatten();
                let b = Instant::now();
                islet_render::elements::draw_elements_in(
                    &mut pixmap,
                    &els,
                    &mut engine,
                    scale,
                    clip.as_ref(),
                    Some(&frame),
                );
                islet_render::rgba_to_bgra(pixmap.data(), &mut out);
                paint_t += b.elapsed().as_secs_f64();
                els_t += (b - a).as_secs_f64();
                n += 1;
            }
            eprintln!(
                "{name}: layout {:.3} ms, paint {:.3} ms per frame",
                els_t * 1e3 / n as f64,
                paint_t * 1e3 / n as f64
            );
        }
    }

    /// `cargo test --release -p islet frame_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn frame_cost() {
        use std::time::Instant;
        let scale = 2.0f32;
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        let (w, h) = ((WINDOW.0 * 2.0) as u32, (WINDOW.1 * 2.0) as u32);
        let mut pixmap = tiny_skia::Pixmap::new(w, h).unwrap();
        let (mut t_draw, mut t_clip, mut t_els, mut t_paint, mut t_swizzle) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let mut out = vec![0u8; (w * h * 4) as usize];
        let mut by_kind = [0.0f64; 4];
        let mut frames = 0;
        for cycle in 0..10 {
            let t0 = cycle as f64 * 2.0;
            click(&mut app, t0);
            for i in 0..120 {
                let t = t0 + i as f64 / 60.0;
                let frame = app.frame(t);
                let a = Instant::now();
                islet_render::draw(&mut pixmap, &frame, scale);
                let b = Instant::now();
                if app.has_content(t) {
                    let els = app.elements(t, &mut engine);
                    let clip = islet_render::elements::needs_clip(&frame, &els, &mut engine)
                        .then(|| islet_render::clip_mask(&frame, w, h, scale))
                        .flatten();
                    let c = Instant::now();
                    let d = Instant::now();
                    for el in &els {
                        let k = match el {
                            Element::Text(_) => 0,
                            Element::Bar { .. } => 1,
                            Element::Icon { .. } => 2,
                            _ => 3,
                        };
                        let s0 = Instant::now();
                        islet_render::elements::draw_elements(
                            &mut pixmap,
                            std::slice::from_ref(el),
                            &mut engine,
                            scale,
                            clip.as_ref(),
                        );
                        by_kind[k] += s0.elapsed().as_secs_f64();
                    }
                    let e = Instant::now();
                    t_clip += (c - b).as_secs_f64();
                    t_els += (d - c).as_secs_f64();
                    t_paint += (e - d).as_secs_f64();
                }
                let f = Instant::now();
                islet_render::rgba_to_bgra(pixmap.data(), &mut out);
                t_swizzle += f.elapsed().as_secs_f64();
                t_draw += (b - a).as_secs_f64();
                frames += 1;
            }
        }
        let ms = |x: f64| x * 1000.0 / frames as f64;
        eprintln!(
            "per frame: draw {:.3} ms, clip {:.3} ms, elements {:.3} ms, paint {:.3} ms, swizzle/copy {:.3} ms",
            ms(t_draw),
            ms(t_clip),
            ms(t_els),
            ms(t_paint),
            ms(t_swizzle)
        );
        eprintln!(
            "paint by kind: text {:.3} ms, bars {:.3} ms, icons {:.3} ms, other {:.3} ms",
            ms(by_kind[0]),
            ms(by_kind[1]),
            ms(by_kind[2]),
            ms(by_kind[3])
        );
    }

    fn copied(text: &str) -> Report {
        Report::Clipboard(islet_core::clipboard::Clip::Text(text.into()), None)
    }

    #[test]
    fn clipboard_history_is_opt_in() {
        use islet_core::clipboard::Clip;
        let mut app = App::new(Demo::None, false);
        app.report(copied("ignored"), 0.0);
        assert!(app.clip.is_empty(), "off by default");
        let mut prefs = IslandPrefs { clipboard: true, ..Default::default() };
        app.set_prefs(prefs.clone());
        app.report(copied("first"), 0.0);
        app.report(copied("second copy\nwith two lines"), 0.0);
        app.set_time(NOW, 0.0);
        click(&mut app, 0.0);
        let cr = app.content_rect(app.pill_rect(5.0));
        let chips = content::clock_chips(cr, ClockRow { clipboard: true, ..ClockRow::default() });
        let (chip, _) = chips.iter().find(|(_, p)| *p == Panel::Clipboard).copied().unwrap();
        press(&mut app, chip, 5.0);
        let mut engine = TextEngine::new();
        let shown = texts(&app, 9.0, &mut engine);
        assert!(shown.iter().any(|s| s == "second copy …"), "{shown:?}");
        // Tapping the older entry copies it again (and moves it to the top).
        let rows = content::list_rows(app.content_rect(app.pill_rect(9.0)), 2);
        press(&mut app, rows[1], 9.0);
        assert_eq!(app.take_clipboard_copies(), [Clip::Text("first".into())]);
        assert_eq!(app.clip.get(0), Some(&Clip::Text("first".into())));
        // Clear history.
        let footer = content::list_footer(app.content_rect(app.pill_rect(9.0)), 2);
        press(&mut app, footer, 9.0);
        assert!(app.clip.is_empty());
        // Turning it off forgets everything and closes the panel.
        app.report(copied("third"), 10.0);
        prefs.clipboard = false;
        app.set_prefs(prefs);
        assert!(app.clip.is_empty() && app.panel.is_none());
    }

    #[test]
    fn clipboard_keeps_pictures_and_skips_excluded_apps() {
        use islet_core::clipboard::{Clip, ClipImage};
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_prefs(IslandPrefs { clipboard: true, ..Default::default() });
        // A password manager on the (default) exclude list: never kept.
        app.report(Report::Clipboard(Clip::Text("hunter2".into()), Some("KeePassXC".into())), 0.0);
        app.report(Report::Clipboard(Clip::Text("from Bitwarden".into()), Some("Bitwarden.exe".into())), 0.0);
        assert!(app.clip.is_empty());
        // An ordinary app's copy is kept; so is a picture.
        app.report(Report::Clipboard(Clip::Text("an address".into()), Some("firefox".into())), 1.0);
        let picture =
            ClipImage { png: Arc::new(vec![1, 2, 3]), width: 1280, height: 720, thumb: song_with_art(true).art };
        app.report(Report::Clipboard(Clip::Image(picture.clone()), Some("Screenshot".into())), 2.0);
        assert_eq!(app.clip.len(), 2);
        // The list shows the picture's thumbnail and size.
        app.set_time(NOW, 0.0);
        click(&mut app, 3.0);
        let cr = app.content_rect(app.pill_rect(8.0));
        let (chip, _) =
            content::clock_chips(cr, app.clock_row()).into_iter().find(|(_, p)| *p == Panel::Clipboard).unwrap();
        press(&mut app, chip, 8.0);
        let shown = texts(&app, 12.0, &mut engine);
        assert!(shown.iter().any(|s| s == "Image, 1280 × 720"), "{shown:?}");
        assert!(app.elements(12.0, &mut engine).iter().any(|e| matches!(e, Element::Art { .. })), "with its thumbnail");
        // Tapping it puts the picture back on the clipboard.
        let rows = content::list_rows(app.content_rect(app.pill_rect(12.0)), 2);
        press(&mut app, rows[0], 12.0);
        assert_eq!(app.take_clipboard_copies(), [Clip::Image(picture)]);
        // A user's own exclude list replaces the default one.
        app.set_prefs(IslandPrefs { clipboard: true, clipboard_exclude: vec!["Slack".into()], ..Default::default() });
        app.report(Report::Clipboard(Clip::Text("secret plans".into()), Some("slack".into())), 20.0);
        app.report(Report::Clipboard(Clip::Text("now kept".into()), Some("KeePassXC".into())), 21.0);
        assert_eq!(app.clip.get(0), Some(&Clip::Text("now kept".into())));
    }

    #[test]
    fn system_monitor_samples_only_while_open() {
        let mut app = App::new(Demo::None, false);
        assert!(!app.sysmon_wanted());
        open_system_panel(&mut app, 0.0);
        assert!(app.sysmon_wanted());
        assert!((app.pill_rect(9.0).h - content::SYSTEM_H).abs() < 0.5);
        let gb = 1 << 30;
        let stats = islet_core::sysmon::Stats {
            cpu: 0.23,
            mem_used: 5 * gb,
            mem_total: 16 * gb,
            disk_used: 400 * gb,
            disk_total: 512 * gb,
            net: None,
        };
        assert!(app.report(Report::System(Some(stats)), 9.0));
        let mut engine = TextEngine::new();
        let texts: Vec<String> = app
            .elements(9.0, &mut engine)
            .into_iter()
            .filter_map(|e| match e {
                Element::Text(t) => Some(t.text),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "23%") && texts.iter().any(|t| t == "5.0 of 16 GB"), "{texts:?}");
        // Back to the clock card stops sampling; so does closing the island.
        let cr = app.content_rect(app.pill_rect(9.0));
        let back = content::list_header(cr);
        let (x, y) = (back.x + 20.0, back.y + 20.0);
        app.handle(Event::PointerDown { x, y, button: Button::Primary }, 9.0);
        app.handle(Event::PointerUp { x, y, button: Button::Primary }, 9.05);
        assert!(!app.sysmon_wanted());
        app.handle(Event::Key(Key::Escape), 10.0);
        open_system_panel(&mut app, 20.0);
        assert!(app.sysmon_wanted());
        app.handle(Event::Key(Key::Escape), 30.0);
        // The pointer is still over the island, whose status strip shows the
        // processor too; pointing away is what stops the readings.
        app.handle(Event::PointerMove { x: 1.0, y: 250.0 }, 31.0);
        assert!(!app.sysmon_wanted());
    }

    /// System monitor and camera/microphone dots for visual review:
    /// `ISLET_SYSTEM_SHEET=/path/out.png cargo test -p islet system_sheet`
    #[test]
    fn system_sheet() {
        let Some(out) = std::env::var_os("ISLET_SYSTEM_SHEET") else { return };
        use islet_core::activity::{Custom, Privacy};
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let gb = 1 << 30;
        let mut clock = App::new(Demo::None, false);
        clock.set_time(NOW, 0.0);
        click(&mut clock, 0.0);
        let mut system = App::new(Demo::None, false);
        open_system_panel(&mut system, 0.0);
        let stats = islet_core::sysmon::Stats {
            cpu: 0.37,
            mem_used: 13 * gb,
            mem_total: 16 * gb,
            disk_used: 470 * gb,
            disk_total: 512 * gb,
            net: None,
        };
        system.report(Report::System(Some(stats)), 0.0);
        let mut idle = App::new(Demo::None, false);
        idle.report(Report::Privacy(Privacy { camera: None, mic: Some(vec![]) }), 0.0);
        let mut compact = App::new(Demo::None, false);
        compact.report(Report::Privacy(Privacy { camera: Some(vec![]), mic: None }), 0.0);
        let job = Custom {
            id: "b".into(),
            title: "Build".into(),
            subtitle: String::new(),
            progress: Some(0.6),
            color: None,
            open: None,
            image: None,
        };
        compact.report(Report::Custom(job), 0.0);
        let apps = [(clock, 4.0), (system, 9.0), (idle, 4.0), (compact, 4.0)];
        let (cw, ch) = (WINDOW.0 as u32, 240u32);
        let mut sheet = Pixmap::new(cw * apps.len() as u32, ch).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, (a, t)) in apps.iter().enumerate() {
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(*t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(*t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(
                i as i32 * cw as i32,
                0,
                cell.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    /// Notification views for visual review:
    /// `ISLET_NOTE_SHEET=/path/out.png cargo test -p islet note_sheet`
    #[test]
    fn note_sheet() {
        let Some(out) = std::env::var_os("ISLET_NOTE_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let make = |open: bool| {
            let mut a = App::new(Demo::None, false);
            a.report(note("Calendar", "Dentist tomorrow", "9:30 at Kampala Dental"), 0.0);
            a.report(note("Chat", "Amina", "See you at 5, bring the charger please"), 0.0);
            a.report(
                note("Mail", "Invoice #42 from Islet Supplies", "Due Friday. Reply to this email with questions."),
                0.0,
            );
            a.tick(0.0);
            if open {
                click(&mut a, 0.1);
            }
            a
        };
        let apps = [make(false), make(true)];
        let (cw, ch) = (WINDOW.0 as u32, 240u32);
        let mut sheet = Pixmap::new(cw * 2, ch).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let t = 3.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(
                i as i32 * cw as i32,
                0,
                cell.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    /// Calendar views for visual review:
    /// `ISLET_CAL_SHEET=/path/out.png cargo test -p islet calendar_sheet`
    #[test]
    fn calendar_sheet() {
        let Some(out) = std::env::var_os("ISLET_CAL_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let make = |open: bool| {
            let mut a = App::new(Demo::None, false);
            let wall0 = 1_800_000_000.0;
            a.set_wall(wall0, 3 * 3600, 0.0);
            let mut lunch = standup(1_800_005_400);
            lunch.summary = "Lunch with Amina".into();
            lunch.location = None;
            let mut review = standup(1_800_012_600);
            review.summary = "Design review: island motion".into();
            review.location = Some("Google Meet".into());
            a.report(Report::Calendar(Some(vec![standup(1_800_000_480), lunch, review])), 0.0);
            a.tick(0.0);
            if open {
                click(&mut a, 0.1);
            }
            a
        };
        let apps = [make(false), make(true)];
        let (cw, ch) = (WINDOW.0 as u32, 230u32);
        let mut sheet = Pixmap::new(cw * 2, ch).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let t = 5.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(
                i as i32 * cw as i32,
                0,
                cell.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    /// The hotspot and power-saving pop-ups and icons, for visual review:
    /// `ISLET_MODES_SHEET=/path/out.png cargo test -p islet modes_sheet`
    #[test]
    fn modes_sheet() {
        let Some(out) = std::env::var_os("ISLET_MODES_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let modes = |hotspot, saver| Report::Modes { airplane: None, dnd: None, hotspot, saver };
        // (hotspot, saver, when to draw): each pop-up, then both icons on the empty island.
        let cells = [(Some(true), None, 1.6), (None, Some(true), 1.6), (Some(true), Some(true), 12.0)];
        let (cw, ch) = (WINDOW.0 as u32, 90u32);
        let mut sheet = Pixmap::new(cw, ch * cells.len() as u32).unwrap();
        sheet.fill(Color::from_rgba8(60, 62, 72, 255));
        for (i, (hotspot, saver, t)) in cells.into_iter().enumerate() {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.report(modes(Some(false), Some(false)), 0.0);
            a.report(modes(hotspot, saver), 1.0);
            // (A pop-up that ended has shrunk back by the time it's drawn.)
            a.tick(if t > 5.0 { t - 4.0 } else { t });
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            sheet.draw_pixmap(
                0,
                (i as u32 * ch) as i32,
                cell.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sheet.save_png(out).unwrap();
    }

    /// The clock card with weather, for visual review:
    /// `ISLET_WEATHER_SHEET=/path/out.png cargo test -p islet weather_sheet`
    #[test]
    fn weather_sheet() {
        let Some(out) = std::env::var_os("ISLET_WEATHER_SHEET") else { return };
        use islet_core::weather::{Sky, Weather};
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let skies = [(Sky::Rain, true), (Sky::PartlyCloudy, true), (Sky::Clear, false), (Sky::Storm, true)];
        let (cw, ch) = (WINDOW.0 as u32, 180u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, (sky, is_day)) in skies.into_iter().enumerate() {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            let w =
                Weather { place: "Kampala".into(), temp_c: 24.3, high_c: Some(27.0), low_c: Some(18.0), sky, is_day };
            a.report(Report::Weather(Some(w)), 0.0);
            click(&mut a, 0.0);
            let t = 5.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    fn laptop(percent: u8, charging: bool) -> islet_core::activity::BatteryDevice {
        islet_core::activity::BatteryDevice {
            id: "laptop".into(),
            name: "Battery".into(),
            kind: islet_core::activity::DeviceKind::Laptop,
            percent,
            charging,
            parts: vec![],
        }
    }

    #[test]
    fn plugging_in_shows_the_charging_notification() {
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.report(Report::Laptop(laptop(57, false)), 0.0);
        assert!(app.report(Report::Laptop(laptop(57, true)), 1.0));
        assert_eq!(app.presentation(), Compact);
        let shown = texts(&app, 1.5, &mut engine);
        assert!(shown.iter().any(|s| s == "Charging") && shown.iter().any(|s| s == "57%"), "{shown:?}");
        assert!(app
            .elements(1.5, &mut engine)
            .iter()
            .any(|e| matches!(e, Element::Icon { icon: islet_render::elements::Icon::Battery(57), .. })));
        assert_eq!(app.accessibility(1.5).label, "Charging, 57%");
        // It goes away by itself, and unplugging says so.
        assert!(app.tick(10.0) || app.presentation() != Compact);
        app.report(Report::Laptop(laptop(57, false)), 20.0);
        assert!(texts(&app, 20.5, &mut engine).iter().any(|s| s == "On battery"));
    }

    /// Charging notifications for visual review:
    /// `ISLET_CHARGE_SHEET=/path/out.png cargo test -p islet charge_sheet`
    #[test]
    fn charge_sheet() {
        let Some(out) = std::env::var_os("ISLET_CHARGE_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let state = |before: (u8, bool), after: (u8, bool)| {
            let mut a = App::new(Demo::None, false);
            a.report(Report::Laptop(laptop(before.0, before.1)), 0.0);
            a.report(Report::Laptop(laptop(after.0, after.1)), 1.0);
            a
        };
        let mut buds = App::new(Demo::None, false);
        let b = |charging| islet_core::activity::BatteryDevice {
            id: "b".into(),
            name: "Galaxy Buds2".into(),
            kind: islet_core::activity::DeviceKind::Earbuds,
            percent: 64,
            charging,
            parts: vec![],
        };
        buds.report(Report::DeviceConnected(b(false)), -100.0);
        buds.report(Report::DeviceChanged(b(true)), 0.0);
        let apps =
            [state((57, false), (57, true)), state((18, true), (18, false)), state((99, true), (100, true)), buds];
        let (cw, ch) = (WINDOW.0 as u32, 50u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let t = 1.6;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, None);
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// HUD screens for visual review:
    /// `ISLET_HUD_SHEET=/path/out.png cargo test -p islet hud_sheet`
    #[test]
    fn hud_sheet() {
        let Some(out) = std::env::var_os("ISLET_HUD_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let huds = [
            Hud::Volume { level: 0.62, muted: false },
            Hud::Volume { level: 0.62, muted: true },
            Hud::Brightness(0.35),
            Hud::CapsLock(true),
        ];
        let (cw, ch) = (WINDOW.0 as u32, 50u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 3).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        let mut cells: Vec<App> = huds
            .iter()
            .map(|h| {
                let mut a = App::new(Demo::None, false);
                a.report(Report::Hud(h.clone()), 0.0);
                a.tick(0.0);
                a
            })
            .collect();
        let mut with_music = App::new(Demo::None, false);
        with_music.report(Report::Media(Some(song(true))), 0.0);
        with_music.report(Report::Hud(Hud::Volume { level: 0.3, muted: false }), 0.0);
        with_music.tick(0.0);
        cells.push(with_music);
        for (i, a) in cells.iter().enumerate() {
            let t = 0.9;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// Timer screens for visual review:
    /// `ISLET_TIMER_SHEET=/path/out.png cargo test -p islet timer_sheet`
    #[test]
    fn timer_sheet() {
        let Some(out) = std::env::var_os("ISLET_TIMER_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let start = |cmd: TimerCommand, music: bool, open: bool| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            if music {
                a.report(Report::Media(Some(song(true))), 0.0);
            }
            a.timer_command(cmd, 0.0);
            a.tick(0.0);
            if open {
                click(&mut a, 0.1);
            }
            a
        };
        let tea = || TimerCommand::Start { secs: 600.0, label: "Tea".into() };
        let focus = || TimerCommand::Focus { work: 1500.0, brk: 300.0, rounds: 4 };
        let mut paused = start(focus(), false, false);
        paused.timer_command(TimerCommand::Pause, 0.2);
        click(&mut paused, 0.3);
        let apps = [start(tea(), false, false), start(tea(), true, false), start(focus(), false, true), paused];
        let (cw, ch) = (WINDOW.0 as u32, 170u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let t = 250.0;
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// The island's styles over a bright wallpaper, for visual review:
    /// `ISLET_STYLE_SHEET=/path/out.png cargo test -p islet style_sheet`
    #[test]
    fn style_sheet() {
        let Some(out) = std::env::var_os("ISLET_STYLE_SHEET") else { return };
        use tiny_skia::{
            Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, PixmapPaint, Point,
            Rect as SkRect, SpreadMode, Transform,
        };
        let mut engine = TextEngine::new();
        let looks = [("black", "blue"), ("tinted", "blue"), ("glass", "blue"), ("tinted-glass", "pink")];
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 3).unwrap();
        // A wallpaper with light and dark parts and a few bright shapes.
        let wall = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(cw as f32 * 2.0, ch as f32 * 3.0),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 190, 120, 255)),
                GradientStop::new(0.5, Color::from_rgba8(240, 110, 160, 255)),
                GradientStop::new(1.0, Color::from_rgba8(70, 110, 230, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        let all = SkRect::from_xywh(0.0, 0.0, cw as f32 * 2.0, ch as f32 * 3.0).unwrap();
        sheet.fill_rect(all, &Paint { shader: wall, ..Paint::default() }, Transform::identity(), None);
        for (i, color) in [(255, 255, 255), (30, 30, 60), (255, 240, 120)].into_iter().enumerate() {
            let mut p = Paint::default();
            p.set_color_rgba8(color.0, color.1, color.2, 200);
            p.anti_alias = true;
            let circle = PathBuilder::from_circle(200.0 + i as f32 * 260.0, 60.0 + i as f32 * 250.0, 110.0).unwrap();
            sheet.fill_path(&circle, &p, FillRule::Winding, Transform::identity(), None);
        }
        let make = |style: &str, accent: &str, music: bool| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            let mut p = a.prefs().clone();
            p.style = style.into();
            p.accent = accent.into();
            a.set_prefs(p);
            if music {
                a.report(Report::Media(Some(song(true))), 0.0);
                a.tick(0.0);
            } else {
                click(&mut a, 0.0);
            }
            a
        };
        let mut apps: Vec<App> = looks.iter().map(|(s, c)| make(s, c, false)).collect();
        apps.push(make("glass", "blue", true));
        apps.push(make("tinted-glass", "green", true));
        for (i, a) in apps.iter().enumerate() {
            let t = 250.0;
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32 + 12);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// The clock card, calendar, stopwatch and to-do list for visual review:
    /// `ISLET_CARDS_SHEET=/path/out.png cargo test -p islet cards_sheet`
    #[test]
    fn cards_sheet() {
        let Some(out) = std::env::var_os("ISLET_CARDS_SHEET") else { return };
        use content::Quick;
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        // The clock card with world clocks, or without.
        let open = |world: bool| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.set_wall(1_793_801_100.0, 0, 0.0);
            a.set_alarms(vec![Alarm { id: 1, hour: 7, minute: 30, label: "Up".into(), days: 0, enabled: true }]);
            let mut p = a.prefs().clone();
            p.world_clocks = if world { vec!["London".into(), "Tokyo".into()] } else { Vec::new() };
            p.card_shown = vec!["todo".into(), "stopwatch".into()];
            a.set_prefs(p);
            let mut todo = islet_core::todo::Todo::default();
            for (i, s) in ["Buy milk", "Call mum", "Finish the essay"].iter().enumerate() {
                let id = todo.add(s).unwrap();
                if i == 0 {
                    todo.toggle(id);
                }
            }
            a.set_todo(todo);
            let at = |d: i64, h: i64| 1_793_750_400 + (d - 4) * 86_400 + h * 3600;
            let ev = |summary: &str, start, end, all_day| islet_core::calendar::CalEvent {
                summary: summary.into(),
                start,
                end,
                all_day,
                location: None,
                link: None,
            };
            let events = vec![
                ev("Dentist", at(4, 16), at(4, 17), false),
                ev("Football practice", at(5, 9), at(5, 10), false),
                ev("History essay due", at(10, 0), at(11, 0), true),
                ev("Trip to Jinja", at(20, 0), at(22, 0), true),
            ];
            a.report(Report::Calendar(Some(events)), 0.0);
            click(&mut a, 0.0);
            a
        };
        let plain = open(false);
        let world = open(true);
        let mut calendar = open(true);
        press_quick(&mut calendar, 5.0, Quick::Calendar);
        let panel = |p: Panel| {
            let mut a = open(true);
            let cr = a.content_rect(a.pill_rect(5.0));
            let (r, _) = *content::clock_chips(cr, a.clock_row()).iter().find(|(_, x)| *x == p).unwrap();
            press(&mut a, r, 5.0);
            a
        };
        let todo = panel(Panel::Todo);
        let mut stopwatch = panel(Panel::Stopwatch);
        let [_, (start, _)] = content::stopwatch_controls(stopwatch.card_rect(9.0));
        press(&mut stopwatch, start, 9.0);
        let [(lap, _), _] = content::stopwatch_controls(stopwatch.card_rect(40.0));
        press(&mut stopwatch, lap, 40.0);
        let mut pill = open(true);
        pill.stopwatch_command(StopwatchCommand::Start, 6.0);
        pill.handle(Event::Key(Key::Escape), 7.0);
        pill.tick(8.0);
        let apps = [plain, world, calendar, todo, stopwatch, pill];
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 3).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let t = 250.0;
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// The agenda card with a Join button, for visual review:
    /// `ISLET_JOIN_SHEET=/path/out.png cargo test -p islet join_sheet`
    #[test]
    fn join_sheet() {
        let Some(out) = std::env::var_os("ISLET_JOIN_SHEET") else { return };
        use tiny_skia::Pixmap;
        let mut engine = TextEngine::new();
        let mut a = App::new(Demo::None, false);
        let review = islet_core::calendar::CalEvent {
            summary: "Design review with the whole product team".into(),
            location: Some("Google Meet, and Room 4 for those in the office".into()),
            link: Some("https://meet.google.com/abc-defg-hij".into()),
            ..standup(1_800_001_200)
        };
        a.set_wall(1_800_000_610.0, 3 * 3600, 610.0);
        a.report(Report::Calendar(Some(vec![review, standup(1_800_009_000)])), 610.0);
        a.tick(610.0);
        click(&mut a, 620.0);
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut cell = Pixmap::new(cw, ch).unwrap();
        cell.fill(tiny_skia::Color::from_rgba8(226, 230, 236, 255));
        let frame = a.frame(700.0);
        islet_render::draw(&mut cell, &frame, 1.0);
        let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
        let els = a.elements(700.0, &mut engine);
        islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
        cell.save_png(out).unwrap();
    }

    /// Wi-Fi and Bluetooth screens for visual review:
    /// `ISLET_CONN_SHEET=/path/out.png cargo test -p islet conn_sheet`
    #[test]
    fn conn_sheet() {
        let Some(out) = std::env::var_os("ISLET_CONN_SHEET") else { return };
        use islet_core::connectivity::{BtDevice, BtState, ConnUpdate, WifiNetwork};
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let mut w = wifi(Some("Home"));
        w.networks.push(WifiNetwork {
            ssid: "Library guest".into(),
            strength: 30,
            secure: false,
            known: false,
            active: false,
        });
        w.networks.push(WifiNetwork {
            ssid: "Neighbour 5G".into(),
            strength: 50,
            secure: true,
            known: false,
            active: false,
        });
        let bt = BtState {
            available: true,
            powered: true,
            devices: vec![
                BtDevice { id: "1".into(), name: "Galaxy Buds2".into(), kind: DeviceKind::Earbuds, connected: true },
                BtDevice { id: "2".into(), name: "MX Master 3".into(), kind: DeviceKind::Mouse, connected: false },
                BtDevice { id: "3".into(), name: "Keychron K2".into(), kind: DeviceKind::Keyboard, connected: false },
                BtDevice {
                    id: "4".into(),
                    name: "DualSense Wireless Controller".into(),
                    kind: DeviceKind::Gamepad,
                    connected: false,
                },
                BtDevice { id: "5".into(), name: "Watch".into(), kind: DeviceKind::Phone, connected: false },
            ],
            can_connect: false,
            note: Some("Windows connects Bluetooth devices in its own settings".into()),
        };
        let make = |panel: Option<usize>, fail: bool| {
            let mut a = App::new(Demo::None, false);
            a.set_time(NOW, 0.0);
            a.report(Report::Connectivity(ConnUpdate::Wifi(w.clone())), 0.0);
            a.report(Report::Connectivity(ConnUpdate::Bluetooth(bt.clone())), 0.0);
            click(&mut a, 0.0);
            if let Some(i) = panel {
                let cr = a.content_rect(a.pill_rect(5.0));
                press(&mut a, content::clock_chips(cr, ClockRow::default())[i].0, 5.0);
                if fail {
                    a.report(
                        Report::Connectivity(ConnUpdate::Failed {
                            message: String::new(),
                            needs_password: Some("Neighbour 5G".into()),
                        }),
                        5.2,
                    );
                }
            }
            a
        };
        let apps = [make(None, false), make(Some(0), false), make(Some(0), true), make(Some(1), false)];
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut sheet = Pixmap::new(cw * 2, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, a) in apps.iter().enumerate() {
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = a.frame(12.0);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = a.elements(12.0, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 2) as i32 * cw as i32, (i / 2) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// Alarm frames for visual review:
    /// `ISLET_ALARM_SHEET=/path/out.png cargo test -p islet alarm_sheet`
    #[test]
    fn alarm_sheet() {
        let Some(out) = std::env::var_os("ISLET_ALARM_SHEET") else { return };
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        let mut engine = TextEngine::new();
        let alarm = Alarm {
            id: 1,
            hour: 6,
            minute: 30,
            label: "Wake up".into(),
            days: islet_core::alarm::WEEKDAYS,
            enabled: true,
        };
        let mut app = App::new(Demo::None, false);
        app.set_clock_style(false);
        app.set_alarms(vec![alarm]);
        app.set_time(LocalTime { hour: 6, minute: 29, ..NOW }, 0.0);
        app.set_time(LocalTime { hour: 6, minute: 30, second: 0, ..NOW }, 1.0);
        let mut music = App::new(Demo::None, false);
        music.set_clock_style(false);
        music.report(Report::Media(Some(song(true))), 0.0);
        music.set_alarms(app.alarms.alarms().to_vec());
        music.set_time(LocalTime { hour: 6, minute: 29, ..NOW }, 0.0);
        music.set_time(LocalTime { hour: 6, minute: 30, second: 0, ..NOW }, 1.0);
        music.handle(Event::Key(Key::Escape), 1.5);
        let mut frames: Vec<(&App, f64)> = vec![(&app, 4.0), (&app, 4.1), (&app, 4.2)];
        let mut compact = App::new(Demo::None, false);
        compact.set_alarms(app.alarms.alarms().to_vec());
        compact.set_time(LocalTime { hour: 6, minute: 29, ..NOW }, 0.0);
        compact.set_time(LocalTime { hour: 6, minute: 30, second: 0, ..NOW }, 1.0);
        compact.handle(Event::Key(Key::Escape), 1.5);
        frames.extend([(&compact, 5.0), (&compact, 5.05), (&music, 5.1)]);
        let (cw, ch) = (WINDOW.0 as u32, 180u32);
        let mut sheet = Pixmap::new(cw * 3, ch * 2).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        for (i, (a, t)) in frames.iter().enumerate() {
            let mut cell = Pixmap::new(cw, WINDOW.1 as u32).unwrap();
            let frame = a.frame(*t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, WINDOW.1 as u32, 1.0);
            let els = a.elements(*t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % 3) as i32 * cw as i32, (i / 3) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// Renders a scripted session (music, a device connecting, the open
    /// player, the device list) into one PNG for visual review:
    /// `ISLET_CONTACT_SHEET=/path/out.png cargo test -p islet contact_sheet`
    #[test]
    fn contact_sheet() {
        let Some(out) = std::env::var_os("ISLET_CONTACT_SHEET") else { return };
        use islet_core::activity::ArtImage;
        use std::sync::Arc;
        use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
        // A generated gradient stands in for album art.
        let (aw, ah) = (64u32, 64u32);
        let mut rgba = Vec::with_capacity((aw * ah * 4) as usize);
        for y in 0..ah {
            for x in 0..aw {
                rgba.extend_from_slice(&[(40 + x * 3) as u8, (20 + y * 2) as u8, 160, 255]);
            }
        }
        let art = ArtImage { width: aw, height: ah, rgba: Arc::new(rgba), dominant: [120, 70, 160] };
        let mut app = App::new(Demo::None, false);
        app.set_time(NOW, 0.0);
        if std::env::var_os("ISLET_CONTACT_NOTCH").is_some() {
            app.set_notch(Some((200.0, 32.0)), 0.0);
        }
        let mut engine = TextEngine::new();
        let mut m = MediaInfo {
            art: Some(art),
            title: "Midnight Signals".into(),
            artist: "The Placeholders".into(),
            ..song(true)
        };
        m.position = Some(37.0);
        type Step = (f64, Box<dyn Fn(&mut App, f64)>);
        let script: Vec<Step> = vec![
            (
                0.2,
                Box::new(move |a: &mut App, t| {
                    a.report(Report::Media(Some(m.clone())), t);
                }),
            ),
            (
                2.0,
                Box::new(|a: &mut App, t| {
                    a.report(Report::DeviceConnected(buds()), t);
                }),
            ),
            (7.0, Box::new(|a: &mut App, t| click(a, t))),
            (10.0, Box::new(|a: &mut App, t| click(a, t))),
            (
                12.0,
                Box::new(|a: &mut App, t| {
                    a.report(
                        Report::DeviceConnected(BatteryDevice {
                            id: "m".into(),
                            name: "Wireless Mouse".into(),
                            kind: DeviceKind::Mouse,
                            percent: 15,
                            charging: false,
                            parts: vec![],
                        }),
                        t,
                    );
                }),
            ),
            (12.6, Box::new(|a: &mut App, t| click(a, t))),
            (14.4, Box::new(|a: &mut App, t| click(a, t))),
            (
                15.0,
                Box::new(|a: &mut App, t| {
                    use islet_core::nav::{RouteInfo, TravelMode, Trip};
                    a.report(
                        Report::Navigation(Some(NavInfo {
                            trip: Trip {
                                label: "Work".into(),
                                destination: "Plot 5, Kampala Road".into(),
                                origin: "Ntinda".into(),
                                mode: TravelMode::Drive,
                                place_id: None,
                            },
                            route: Some(RouteInfo {
                                duration: 1530.0,
                                free_flow: 1200.0,
                                distance_m: 12345.0,
                                first_step: Some("Turn left onto Kampala Rd".into()),
                                maneuver: Some("TURN_LEFT".into()),
                            }),
                            error: None,
                            phone: None,
                        })),
                        t,
                    );
                }),
            ),
            (16.5, Box::new(|a: &mut App, t| click(a, t))),
        ];
        let times: Vec<f64> = (0..60).map(|i| i as f64 * 0.3).collect();
        let cols = 6usize;
        let rows = times.len().div_ceil(cols);
        let (cw, ch) = (WINDOW.0 as u32, WINDOW.1 as u32);
        let mut sheet = Pixmap::new(cw * cols as u32, ch * rows as u32).unwrap();
        sheet.fill(Color::from_rgba8(226, 230, 236, 255));
        let mut cell = Pixmap::new(cw, ch).unwrap();
        let mut next = 0;
        for (i, &t) in times.iter().enumerate() {
            while next < script.len() && script[next].0 <= t {
                (script[next].1)(&mut app, script[next].0);
                next += 1;
            }
            app.tick(t);
            let frame = app.frame(t);
            islet_render::draw(&mut cell, &frame, 1.0);
            let clip = islet_render::clip_mask(&frame, cw, ch, 1.0);
            let els = app.elements(t, &mut engine);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, 1.0, clip.as_ref());
            let (x, y) = ((i % cols) as i32 * cw as i32, (i / cols) as i32 * ch as i32);
            sheet.draw_pixmap(x, y, cell.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        sheet.save_png(out).unwrap();
    }

    /// Frames for the laptop promo video, drawn by the island's own code
    /// with its real springs, 30 a second. Off unless ISLET_PROMO_DIR names
    /// a folder to write them to (scripts/promo/make-videos.py runs it).
    #[test]
    fn promo_frames() {
        use islet_core::weather::{Sky, Weather};
        use tiny_skia::Pixmap;
        let Some(dir) = std::env::var_os("ISLET_PROMO_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = TextEngine::new();
        let mut app = App::new(Demo::None, false);
        app.set_prefs(lyrics_on());
        app.set_time(LocalTime { hour: 10, minute: 8, second: 0, ..NOW }, 0.0);
        let w =
            Weather { place: "Home".into(), temp_c: 24.0, high_c: None, low_c: None, sky: Sky::Clear, is_day: true };
        app.report(Report::Weather(Some(w)), 0.0);
        app.report(Report::Laptop(laptop(84, false)), 0.0);
        // A cover: a soft pink-to-violet gradient.
        let side = 64usize;
        let mut rgba = Vec::with_capacity(side * side * 4);
        for y in 0..side {
            for x in 0..side {
                let f = (x + y) as f32 / (2 * side) as f32;
                rgba.extend_from_slice(&[
                    (224.0 - 133.0 * f) as u8,
                    (68.0 - 26.0 * f) as u8,
                    (106.0 + 108.0 * f) as u8,
                    255,
                ]);
            }
        }
        let art = islet_core::activity::ArtImage {
            width: side as u32,
            height: side as u32,
            rgba: Arc::new(rgba),
            dominant: [224, 68, 106],
        };
        let tune = MediaInfo {
            title: "Midnight Drive".into(),
            artist: "The Example Band".into(),
            art: Some(art),
            duration: Some(215.0),
            position: Some(40.0),
            ..song(true)
        };
        let words = Arc::new(islet_core::lyrics::parse_lrc(
            "[00:44.00]Headlights on the empty road\n[00:46.60]Every sign is glowing gold\n[00:49.20]Turn it up and let it go\n[00:51.80]We're nearly home\n[00:54.40]Nearly home\n",
        ));
        let scale = 2.5f32;
        let (cw, ch) = ((WINDOW.0 * f64::from(scale)) as u32, (WINDOW.1 * f64::from(scale)) as u32);
        let fps = 30.0;
        type Step = Box<dyn Fn(&mut App, f64)>;
        let escape = |a: &mut App, t: f64| {
            a.handle(Event::Key(Key::Escape), t);
        };
        let play = move |a: &mut App, t: f64| {
            a.report(Report::Media(Some(MediaInfo { position_at: t, ..tune.clone() })), t);
            if let Some(k) = a.lyrics_wanted().map(|w| w.key()) {
                a.report(Report::Lyrics(k, Some(words.clone())), t);
            }
        };
        // Which video: the music tour (default), a meeting, or a day at the desk.
        let reel = std::env::var("ISLET_PROMO_REEL").unwrap_or_default();
        let (seconds, steps): (f64, Vec<(f64, Step)>) = match reel.as_str() {
            "meeting" => {
                // 09:55, with the standup at 10:00 and a video-call link.
                app.set_time(LocalTime { hour: 9, minute: 55, second: 0, ..NOW }, 0.0);
                // 09:55 UTC on the wall clock too, so the card's times match.
                let wall0 = 1_799_971_200.0 + 9.0 * 3600.0 + 55.0 * 60.0;
                app.set_wall(wall0, 0, 0.0);
                let standup = islet_core::calendar::CalEvent {
                    summary: "Team standup".into(),
                    start: wall0 as i64 + 300,
                    end: wall0 as i64 + 1200,
                    all_day: false,
                    location: Some("Video call".into()),
                    link: Some("https://meet.google.com/abc-defg-hij".into()),
                };
                app.report(Report::Calendar(Some(vec![standup])), 0.0);
                let call = |a: &mut App, t: f64| {
                    a.report(Report::Calendar(Some(vec![])), t);
                    a.report(
                        Report::Privacy(islet_core::activity::Privacy {
                            camera: Some(vec!["Meet".into()]),
                            mic: Some(vec!["Meet".into()]),
                        }),
                        t,
                    );
                };
                let mute = |a: &mut App, t: f64| {
                    let r = content::call_mute_button(a.card_rect(t));
                    press(a, r, t);
                    a.report(Report::MicMuted(true), t);
                };
                (
                    17.0,
                    vec![
                        (2.4, Box::new(click) as Step),
                        (6.0, Box::new(escape)),
                        (6.8, Box::new(call)),
                        (11.0, Box::new(click)),
                        (13.2, Box::new(mute)),
                        (15.6, Box::new(escape)),
                    ],
                )
            }
            "styles" => {
                // Control Centre in each layout, then with a photo and a tint of your own.
                use islet_core::connectivity::{BtState, ConnUpdate};
                app.set_cc_photo(Some(dusk_photo()));
                app.report(Report::Connectivity(ConnUpdate::Wifi(wifi(Some("Home")))), 0.0);
                let bt = BtState { available: true, powered: true, ..BtState::default() };
                app.report(Report::Connectivity(ConnUpdate::Bluetooth(bt)), 0.0);
                app.report(Report::Volume(0.55, false), 0.0);
                app.report(Report::Brightness(0.8), 0.0);
                let look = |cc_style: &'static str, photo: bool, style: &'static str, tint: &'static str| {
                    move |a: &mut App, _t: f64| {
                        a.set_prefs(IslandPrefs {
                            cc_style: cc_style.into(),
                            cc_photo: photo,
                            style: style.into(),
                            tint: tint.into(),
                            ..IslandPrefs::default()
                        });
                    }
                };
                (
                    17.0,
                    vec![
                        (0.0, Box::new(look("classic", false, "black", "")) as Step),
                        (0.6, Box::new(click)),
                        (2.9, Box::new(escape)),
                        (3.4, Box::new(look("modules", false, "black", ""))),
                        (3.8, Box::new(click)),
                        (6.1, Box::new(escape)),
                        (6.6, Box::new(look("sliders", false, "black", ""))),
                        (7.0, Box::new(click)),
                        (9.3, Box::new(escape)),
                        (9.8, Box::new(look("dock", true, "black", ""))),
                        (10.2, Box::new(click)),
                        (12.5, Box::new(escape)),
                        (13.0, Box::new(look("modules", false, "tinted", "#d6336c"))),
                        (13.4, Box::new(click)),
                        (16.2, Box::new(escape)),
                    ],
                )
            }
            "languages" => {
                // Control Centre, one language after another.
                use islet_core::weather::{Sky, Weather};
                app.set_prefs(IslandPrefs {
                    world_clocks: vec!["London".into(), "Tokyo".into()],
                    ..IslandPrefs::default()
                });
                let w = Weather {
                    place: "Kampala".into(),
                    temp_c: 24.0,
                    high_c: Some(27.0),
                    low_c: Some(17.0),
                    sky: Sky::PartlyCloudy,
                    is_day: true,
                };
                app.report(Report::Weather(Some(w)), 0.0);
                let speak = |code: &'static str| {
                    move |_a: &mut App, _t: f64| {
                        islet_core::i18n::set_language(code);
                    }
                };
                let mut steps: Vec<(f64, Step)> = vec![(0.0, Box::new(speak("en"))), (0.5, Box::new(click))];
                for (i, code) in ["es", "fr", "de", "pt", "ru", "zh", "ja", "ar", "hi"].into_iter().enumerate() {
                    steps.push((2.2 + 1.6 * i as f64, Box::new(speak(code))));
                }
                (17.0, steps)
            }
            "together2" => {
                // 0.14 and 0.15: the phone's directions, a call answered from
                // the computer, and the tall volume card.
                use islet_core::activity::{PhoneCall, PhoneDirections};
                app.set_prefs(IslandPrefs { hud_style: "card".into(), ..lyrics_on() });
                let steer = |next: &'static str, detail: &'static str| {
                    move |a: &mut App, t: f64| {
                        let d = PhoneDirections {
                            next: next.into(),
                            detail: detail.into(),
                            app: "Maps".into(),
                            phone: "My phone".into(),
                        };
                        a.report(Report::PhoneNav(Some(d)), t);
                    }
                };
                let call = PhoneCall {
                    name: "Amina Nakato".into(),
                    phone: "My phone".into(),
                    app: "Phone".into(),
                    ringing: true,
                    elapsed: 0.0,
                    answer: true,
                    decline: true,
                    hang_up: false,
                };
                let ring = {
                    let call = call.clone();
                    move |a: &mut App, t: f64| {
                        a.report(Report::PhoneCall(Some(call.clone())), t);
                    }
                };
                let answer = {
                    let call = call.clone();
                    move |a: &mut App, t: f64| {
                        if let Some((r, _)) = content::phone_call_buttons(a.card_rect(t), &call).first() {
                            press(a, *r, t);
                        }
                        let on = PhoneCall { ringing: false, hang_up: true, ..call.clone() };
                        a.report(Report::PhoneCall(Some(on)), t + 0.2);
                    }
                };
                let hang_up = |a: &mut App, t: f64| {
                    a.report(Report::PhoneCall(None), t);
                };
                let volume = |a: &mut App, t: f64| {
                    a.report(Report::Hud(Hud::Volume { level: 0.35, muted: false }), t);
                };
                let grab = |a: &mut App, t: f64| {
                    let s = content::hud_card_slider(a.settled_pill());
                    a.handle(
                        Event::PointerDown { x: s.x + s.w / 2.0, y: s.bottom() - s.h * 0.35, button: Button::Primary },
                        t,
                    );
                };
                let slide = |to: f64| {
                    move |a: &mut App, t: f64| {
                        let s = content::hud_card_slider(a.settled_pill());
                        a.handle(Event::PointerMove { x: s.x + s.w / 2.0, y: s.bottom() - s.h * to }, t);
                    }
                };
                let release = |a: &mut App, t: f64| {
                    let s = content::hud_card_slider(a.settled_pill());
                    a.handle(
                        Event::PointerUp { x: s.x + s.w / 2.0, y: s.bottom() - s.h * 0.85, button: Button::Primary },
                        t,
                    );
                };
                (
                    17.0,
                    vec![
                        (0.8, Box::new(steer("250 m", "Turn left onto Kampala Road")) as Step),
                        (2.4, Box::new(click)),
                        (4.6, Box::new(escape)),
                        (5.2, Box::new(steer("100 m", "Keep right onto Jinja Road"))),
                        (6.4, Box::new(ring)),
                        (8.6, Box::new(answer)),
                        (10.6, Box::new(escape)),
                        (11.4, Box::new(hang_up)),
                        (12.0, Box::new(volume)),
                        (12.6, Box::new(grab)),
                        (13.0, Box::new(slide(0.5))),
                        (13.3, Box::new(slide(0.7))),
                        (13.6, Box::new(release)),
                    ],
                )
            }
            "together" => {
                // The phone and the computer together: a message answered, the phone rung, a copy shared.
                use islet_core::activity::{BatteryDevice, DeviceKind, Note};
                use islet_core::phone::PHONE_DEVICE;
                let phone = |a: &mut App, t: f64| {
                    let device = BatteryDevice {
                        id: PHONE_DEVICE.into(),
                        name: "My phone".into(),
                        kind: DeviceKind::Phone,
                        percent: 76,
                        charging: false,
                        parts: Vec::new(),
                    };
                    a.report(Report::DeviceConnected(device), t);
                };
                let message = |a: &mut App, t: f64| {
                    let note = Note {
                        app: "Messages · My phone".into(),
                        summary: "Sam".into(),
                        body: "Lunch at 1? The usual place".into(),
                        reply: Some("m1".into()),
                        phone: None,
                    };
                    a.report(Report::Notification(note), t);
                };
                let answer = |a: &mut App, t: f64| {
                    let card = content::below_header(a.content_rect(a.settled_pill()));
                    let chips =
                        content::quick_reply_chips(card, &a.quick_replies(), true, a.activities.notes().count());
                    if let Some(r) = chips.get(1) {
                        press(a, *r, t);
                    }
                };
                let menu = |a: &mut App, t: f64| {
                    let (x, y) = centre(a, t);
                    a.handle(Event::PointerDown { x, y, button: Button::Secondary }, t);
                };
                let ring = |a: &mut App, t: f64| {
                    let items = a.menu_items(t);
                    if let Some(i) = items.iter().position(|m| m.action == content::MenuAction::RingPhone) {
                        let r = content::menu_rows(a.content_rect(a.pill_rect(t)), items.len())[i];
                        press(a, r, t);
                    }
                };
                let shared = |a: &mut App, t: f64| {
                    a.report(Report::Shared("My phone".into(), "Room 12B, second floor".into()), t);
                };
                (
                    17.0,
                    vec![
                        (0.5, Box::new(phone) as Step),
                        (3.0, Box::new(message)),
                        (6.0, Box::new(click)),
                        (8.2, Box::new(answer)),
                        (9.6, Box::new(menu)),
                        (11.2, Box::new(ring)),
                        (12.6, Box::new(shared)),
                        (14.4, Box::new(click)),
                        (16.4, Box::new(escape)),
                    ],
                )
            }
            "desk" => {
                app.report(Report::System(Some(stats(0.18))), 0.0);
                let buds_in = |a: &mut App, t: f64| {
                    a.report(Report::DeviceConnected(buds()), t);
                };
                (
                    17.0,
                    vec![
                        (0.8, Box::new(hover) as Step),
                        (
                            3.2,
                            Box::new(|a: &mut App, t: f64| {
                                a.handle(Event::PointerLeave, t);
                            }),
                        ),
                        (4.0, Box::new(buds_in)),
                        (7.0, Box::new(play)),
                        (10.4, Box::new(click)),
                        (14.6, Box::new(escape)),
                    ],
                )
            }
            _ => (
                15.0,
                vec![
                    (1.0, Box::new(hover) as Step),
                    (
                        3.4,
                        Box::new(|a: &mut App, t: f64| {
                            a.handle(Event::PointerLeave, t);
                        }),
                    ),
                    (4.4, Box::new(play)),
                    (7.0, Box::new(click)),
                    (11.4, Box::new(escape)),
                ],
            ),
        };
        if reel == "languages" {
            // Chinese, Japanese, Arabic and Hindi need the system's fonts.
            engine.add_system_fonts();
        }
        let mut next = 0;
        for i in 0..(seconds * fps) as u32 {
            let t = f64::from(i) / fps;
            while next < steps.len() && steps[next].0 <= t {
                (steps[next].1)(&mut app, t);
                next += 1;
            }
            app.tick(t);
            let mut cell = Pixmap::new(cw, ch).unwrap();
            let frame = app.frame(t);
            islet_render::draw(&mut cell, &frame, scale);
            let els = app.elements(t, &mut engine);
            let mask = islet_render::clip_mask(&frame, cw, ch, scale);
            islet_render::elements::draw_elements(&mut cell, &els, &mut engine, scale, mask.as_ref());
            cell.save_png(dir.join(format!("f{i:04}.png"))).unwrap();
        }
        islet_core::i18n::set_language("en");
    }
}
