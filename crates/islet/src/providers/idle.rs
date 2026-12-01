//! How long since the last key press or pointer move, for "pick up where
//! you left off": the phone is offered what the computer was doing once
//! you've been away a few minutes. Read every 20 seconds, and only while
//! a phone is connected.

/// Seconds since the last input, or None where this system can't tell.
#[cfg(target_os = "windows")]
pub fn seconds() -> Option<f64> {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` is a properly sized LASTINPUTINFO the call fills in.
    let ok = unsafe { GetLastInputInfo(&mut info) }.as_bool();
    // SAFETY: no arguments; returns milliseconds since boot (wraps every 49 days, as dwTime does).
    let now = unsafe { GetTickCount() };
    ok.then(|| f64::from(now.wrapping_sub(info.dwTime)) / 1000.0)
}

#[cfg(target_os = "macos")]
pub fn seconds() -> Option<f64> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // kCGEventSourceStateCombinedSessionState, kCGAnyInputEventType.
    // SAFETY: a plain query with constant arguments.
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
    s.is_finite().then_some(s.max(0.0))
}

#[cfg(target_os = "linux")]
pub fn seconds() -> Option<f64> {
    use std::sync::OnceLock;
    static BUS: OnceLock<Option<zbus::blocking::Connection>> = OnceLock::new();
    let bus = BUS.get_or_init(|| zbus::blocking::Connection::session().ok()).as_ref();
    if let Some(bus) = bus {
        // GNOME (X11 and Wayland): milliseconds.
        let gnome = bus.call_method(
            Some("org.gnome.Mutter.IdleMonitor"),
            "/org/gnome/Mutter/IdleMonitor/Core",
            Some("org.gnome.Mutter.IdleMonitor"),
            "GetIdletime",
            &(),
        );
        if let Some(ms) = gnome.ok().and_then(|m| m.body().deserialize::<u64>().ok()) {
            return Some(ms as f64 / 1000.0);
        }
        // KDE Plasma and others with the freedesktop screen saver: seconds.
        let fdo = bus.call_method(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            Some("org.freedesktop.ScreenSaver"),
            "GetSessionIdleTime",
            &(),
        );
        if let Some(s) = fdo.ok().and_then(|m| m.body().deserialize::<u32>().ok()) {
            return Some(f64::from(s));
        }
    }
    x11_idle()
}

/// The X server's own count, where there is one (XScreenSaver extension).
#[cfg(target_os = "linux")]
fn x11_idle() -> Option<f64> {
    use x11rb::connection::Connection;
    use x11rb::protocol::screensaver::ConnectionExt;
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let info = conn.screensaver_query_info(root).ok()?.reply().ok()?;
    Some(f64::from(info.ms_since_user_input) / 1000.0)
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn seconds() -> Option<f64> {
    None
}

/// Away after this long without input (seconds)…
pub const AWAY_AFTER: f64 = 180.0;
/// …and back once input is this recent.
pub const BACK_WITHIN: f64 = 15.0;

/// Away or back, from successive readings: Some(true) when you've just
/// gone, Some(false) when you've just come back.
#[derive(Debug, Default)]
pub struct Presence {
    away: bool,
}

impl Presence {
    pub fn read(&mut self, idle: f64) -> Option<bool> {
        if !self.away && idle >= AWAY_AFTER {
            self.away = true;
            Some(true)
        } else if self.away && idle <= BACK_WITHIN {
            self.away = false;
            Some(false)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn away_after_three_minutes_back_on_the_next_touch() {
        let mut p = Presence::default();
        assert_eq!(p.read(20.0), None);
        assert_eq!(p.read(190.0), Some(true));
        assert_eq!(p.read(400.0), None, "said once");
        assert_eq!(p.read(60.0), None, "not back until input is recent");
        assert_eq!(p.read(3.0), Some(false));
        assert_eq!(p.read(1.0), None);
        // Whatever this machine says, it is a number or nothing.
        if let Some(s) = seconds() {
            assert!(s >= 0.0);
        }
    }
}
