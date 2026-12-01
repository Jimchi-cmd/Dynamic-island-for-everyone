//! Command-line commands that talk to the running island (or set it up).
//!
//! ```text
//! islet                                   run the island
//! islet nav start <destination> --from <origin> [--label <name>] [--mode drive|two-wheeler|walk|bicycle|transit]
//! islet nav stop
//! islet key routes                        read a Google Routes API key from stdin into the OS keychain
//! ```

use crate::providers::connectivity::{self as conn, ConnectError};
use crate::{autostart, config, control, net, providers, secrets};
use control::Control;
use islet_core::alarm::{self, Alarm};
use islet_core::connectivity::Radio;
use islet_core::i18n::{t as tr, tf};
use islet_core::nav::{TravelMode, Trip};
use islet_core::timer::{self, TimerCommand};

pub const USAGE: &str = "\
Usage:
  islet                                    run the island
  islet nav start <destination> --from <origin> [--label <name>] [--mode <mode>]
                                           show live ETA to <destination> (modes: drive,
                                           two-wheeler, walk, bicycle, transit)
  islet nav stop                           stop showing the trip
  islet places <text> [--json]             destination suggestions (Google Places, your key)
  islet key routes                         store your Google Routes API key in the OS
                                           keychain (reads one line from stdin)
  islet key routes --clear                 remove it
  islet stopwatch start|pause|resume|lap|reset
                                           a stopwatch on the island
  islet class add <day> <start> <end> <name> [--room <where>]
                                           a lesson for your timetable (mon 9:00 10:00 Maths)
  islet class [--json]                     your timetable; the clock card counts down to lessons
  islet class remove <n>                   delete lesson n
  islet phone pair [--new] [--json]        pair an Android phone: shows the code the
                                           Islet app scans; --new makes a fresh key
  islet phone status [--json]              is a phone paired, and where the island listens
  islet phone unpair                       forget the phone
  islet phone ring                         make the phone ring until it's found
  islet phone send <text>|-                text or a link for the phone's clipboard (- reads stdin)
  islet phone reply <text>|-               answer the phone's newest message
  islet phone replies [<a|b|c>|default]    the quick replies under the phone's messages
  islet speedtest [--json]                 measure the connection (about 36 MB, with Cloudflare's
                                           speed-test servers; only when you run it)
  islet plugins [--json|--where|reload]    your plugin widgets (scripts in the plugins folder; see
                                           docs/plugins.md); reload rereads the folder
  islet windows [--json]                   the windows open now (on macOS: the apps), with their ids
  islet windows focus <id>                 bring one of them to the front
  islet launcher                           open the quick launcher (apps, web, sums, conversions);
                                           bind it to a key in your system's keyboard settings
  islet note [<text>]                      add a line to Islet notes.txt in Documents;
                                           bind it to a key in your system's keyboard settings
  islet note --where                       where that file is
  islet todo add                           add a note or to-do (one line from stdin)
  islet todo [--json]                      your list
  islet todo done|remove <id>              tick an item (again to untick), or delete it
  islet todo clear-done                    delete the finished ones
  islet shortcut add --name <name> --target <folder, file, script or https link>
                                           a button of your own on the island
  islet shortcut [--json]                  your shortcuts
  islet shortcut remove <number>           delete one
  islet world add|remove <city>            world clocks on the clock card
  islet world [--json]                     your world clocks
  islet world cities                       the cities to choose from
  islet performance [auto|full|light|saver]
                                           how much Islet keeps and how smoothly it moves: full
                                           (60 fps, long histories), light (for 4 GB laptops),
                                           saver (light and still, for battery), or auto (full,
                                           light on a low-end computer)
  islet language [auto|en|es|fr|de|pt|ru|zh|ja|ar|hi]
                                           the language Islet speaks; auto follows the system
  islet alarm add <time> [--label <name>] [--days <days>]
                                           set an alarm: 7:30, 19:30 or 7:30pm; days:
                                           once (default), daily, weekdays, weekends, mon,wed,…
  islet alarm list [--json]                your alarms
  islet alarm remove|on|off <id>           delete, turn on or turn off an alarm
  islet alarm stop|snooze                  answer a ringing alarm
  islet timer start <duration> [--label <name>]
                                           a countdown on the island: 25m, 1h30m, 90s, 1:30
  islet timer pause|resume|stop
  islet focus [--work 25m] [--break 5m] [--rounds 4]
                                           a focus session: work and breaks, with a chime
  islet focus streak [--json]              days in a row with a finished focus round
  islet wifi list [--scan] [--json]        nearby Wi-Fi networks
  islet wifi connect <name> [--password-stdin]
                                           join a network (the password is read from stdin)
  islet wifi on|off                        turn Wi-Fi on or off
  islet bt list [--json]                   paired Bluetooth devices
  islet bt connect|disconnect <id>         connect or disconnect one (id from bt list)
  islet bt on|off                          turn Bluetooth on or off
  islet weather                            the weather now (if a place is set)
  islet weather set <city>                 show weather for a place (Open-Meteo, no key)
  islet weather search <city> [--json]     find places by name
  islet weather off                        stop fetching weather
  islet calendar [--json]                  your next events (from the calendar link)
  islet calendar set                       read a private iCal (ICS) link from stdin into the
                                           OS keychain and turn calendar on
  islet calendar on|off|clear              show events or not; clear removes the link
  islet activity start|update <id> --title <text> [--subtitle <text>] [--progress 0-100]
                                 [--color #rrggbb] [--open <file or link>]
                                           show your own live activity (a build, a download…)
  islet activity end <id>                  remove it
  islet rules hide [--json]                apps in front of which the island steps aside
  islet rules hide add|remove <app>        change that list (a game, Steam, PowerPoint…)
  islet clipboard exclude [--json]         apps whose copies the clipboard history never keeps
  islet clipboard exclude add|remove <app> change that list
  islet shelf [--json]                     files on the shelf (drop files on the island to add)
  islet shelf clear                        empty the shelf (the files themselves stay)
  islet spotify login <client-id>          show Spotify playback from your other devices (opens
                                           the browser; register the redirect URI first)
  islet spotify logout|on|off
  islet media hide|show <app>              hide (or show again) one app's Now Playing
  islet toggle                             open the island, or close it
  islet caps-lock on|off                   show the Caps Lock pop-up (used by the GNOME extension)
  islet look accent <colour>               blue, indigo, purple, pink, red, orange, yellow, lime,
                                           green, mint, teal or graphite
  islet look style <style>                 what the island is made of: black, tinted, glass or
                                           tinted-glass
  islet look shape pill|notch              the outline; notch is square at the top and joins the
                                           top of the screen
  islet look motion calm|normal|bouncy     how the island moves: slow with no bounce, as designed,
                                           or with more bounce
  islet look hud bar|card                  the volume and brightness pop-ups: a bar, or a tall
                                           card with a slider to drag
  islet look tint <#rrggbb>|accent         the colour of the tinted styles (accent: the accent colour)
  islet look control-centre <layout>       classic, modules, sliders or dock
  islet look photo <file>|none             a photo (PNG or JPEG) behind Control Centre, or none;
                                           - reads it from stdin, base64-encoded
  islet card order <button,…>|default      Control Centre's buttons in this order: wifi,
                                           bluetooth, timer, system, controls, calendar,
                                           screenshot, lock, shelf, todo, stopwatch,
                                           clipboard, shortcuts (any left out follow)
  islet fonts [--json]                     the fonts installed on this computer
  islet look font <name>|default           the island's text in one of them, or the built-in font
  islet look clock time|date|seconds       what the empty island shows
  islet look hours auto|12|24              12-hour (2:05 PM) or 24-hour (14:05) times; auto follows
                                           the system's language
  islet card                               the clock card's buttons
  islet card show|hide <button>            timer, calendar, screenshot, lock, system, todo, stopwatch
  islet look size small|medium|large       the island's size
  islet look size <size>|default --display <name>
                                           a size for one display
  islet look position top|top-left|top-right|bottom
                                           where on the display the island sits
  islet look offset <px>                   gap above the island, 0–40 px
  islet look display <name>|primary|all    which display (names from `islet displays`), or all
  islet displays [--json]                  connected displays, primary first
  islet hotkey [<keys>|off]                the shortcut for that, e.g. Ctrl+Alt+I
  islet hotkey launcher|note [<keys>|off]  shortcuts for the launcher and for a quick note
  islet set <setting> on|off               volume-hud, brightness-hud, caps-lock-hud,
                                           notifications, calendar, fahrenheit, web-artwork,
                                           spotify, privacy-dots, clipboard, lyrics, auto-hide, calls, downloads,
                                           idle-clock, hover-status, wifi-popup, focus-quiet, performance-alert, plugins,
                                           album-border, mode-indicators, album-glow, visualizer,
                                           screenshot-preview, phone
  islet prefs [--json]                     the island's settings
  islet autostart on|off                   start Islet when you log in (or stop doing so)
  islet status [--json]                    is Islet running, and how it is set up
  islet quit                               close the running island
  islet update check [--early] [--json]    ask GitHub for the latest release (--early: early
                                           builds too)
  islet --version
  islet --help                             this text";

/// Run a command if `args` (without the program name) names one.
/// Returns None when the island itself should run.
pub fn run(args: &[String]) -> Option<Result<String, String>> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    Some(match a.as_slice() {
        [] => return None,
        [flag, ..] if flag.starts_with("--") && !matches!(*flag, "--help" | "-h" | "--version") => return None,
        ["--help" | "-h" | "help", ..] => Ok(USAGE.to_string()),
        ["--version" | "-V"] => Ok(format!("islet {}", env!("CARGO_PKG_VERSION"))),
        ["nav", "start", rest @ ..] => parse_trip(rest).and_then(start_trip),
        ["nav", "stop"] => stop_trip(),
        ["key", "routes"] => store_key(),
        ["stopwatch", cmd] => stopwatch(cmd),
        ["class"] => Ok(class_text()),
        ["class", "--json"] => serde_json::to_string(&load_timetable().lessons).map_err(|e| e.to_string()),
        ["class", "add", day, start, end, name, rest @ ..] => class_add(day, start, end, name, rest),
        ["class", "remove", n] => class_remove(n),
        ["phone", "pair"] => phone_pair(false, false),
        ["phone", "pair", "--json"] => phone_pair(false, true),
        ["phone", "pair", "--new"] => phone_pair(true, false),
        ["phone", "pair", "--new", "--json"] => phone_pair(true, true),
        ["phone", "status"] => Ok(phone_status(false)),
        ["phone", "status", "--json"] => Ok(phone_status(true)),
        ["phone", "unpair"] => phone_unpair(),
        ["phone", "ring"] => control::send(&Control::PhoneRing).map(|_| tr("Ringing your phone.").into()),
        ["phone", "send", rest @ ..] => text_arg(rest, "Type what to send and press Enter:")
            .and_then(|text| control::send(&Control::PhoneSend(text)))
            .map(|_| tr("Sent to your phone.").into()),
        ["phone", "reply", "--to", id, rest @ ..] => {
            if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                Err(tr("That message can't be answered from here.").into())
            } else {
                text_arg(rest, "Type your reply and press Enter:")
                    .and_then(|text| control::send(&Control::PhoneReplyTo(id.to_string(), text)))
                    .map(|_| tr("Sent.").into())
            }
        }
        ["phone", "reply", rest @ ..] => text_arg(rest, "Type your reply and press Enter:")
            .and_then(|text| control::send(&Control::PhoneReply(text)))
            .map(|_| tr("Sent.").into()),
        ["phone", "replies"] => Ok(phone_replies_text()),
        ["phone", "replies", "default"] => set_look(|p| {
            p.phone_replies.clear();
            Ok(tr("The usual quick replies.").into())
        }),
        ["phone", "replies", "-"] => read_lines().and_then(|lines| set_phone_replies(&lines)),
        ["phone", "replies", list] => set_phone_replies(&list.split('|').map(String::from).collect::<Vec<_>>()),
        ["speedtest"] => crate::net::speed_test().map(|r| {
            format!(
                "{}\n({:.0} MB used, with Cloudflare's speed-test servers)",
                islet_core::speedtest::describe(&r),
                r.bytes_used as f64 / 1e6
            )
        }),
        ["speedtest", "--json"] => {
            crate::net::speed_test().and_then(|r| serde_json::to_string(&r).map_err(|e| e.to_string()))
        }
        ["plugins"] => Ok(plugins_text()),
        ["plugins", "--json"] => Ok(plugins_json()),
        ["plugins", "--where"] => crate::providers::plugins::folder()
            .map(|p| p.display().to_string())
            .ok_or_else(|| "no settings folder".to_string()),
        ["plugins", "reload"] => {
            let _ = control::send(&Control::PluginsReload);
            Ok(plugins_text())
        }
        ["windows"] => crate::switcher::list().map(|w| windows_text(&w)),
        ["windows", "--json"] => {
            crate::switcher::list().and_then(|w| serde_json::to_string(&w).map_err(|e| e.to_string()))
        }
        ["windows", "focus", id] => crate::switcher::focus(id).map(|()| String::new()),
        ["launcher"] => {
            crate::open_settings("launcher");
            Ok(String::new())
        }
        ["note", "--where"] => notes_file().map(|p| p.display().to_string()),
        ["note"] => read_line("Type a note and press Enter:").and_then(|line| add_note(&line)),
        ["note", first, rest @ ..] if !first.starts_with('-') => {
            add_note(&std::iter::once(first).chain(rest).copied().collect::<Vec<_>>().join(" "))
        }
        ["todo"] => Ok(todo_text()),
        ["todo", "--json"] => serde_json::to_string(&load_todo().items).map_err(|e| e.to_string()),
        ["todo", "add"] => read_line("Type a note and press Enter:")
            .and_then(|line| edit_todo(|t| t.add(&line).map(|_| "Added.".to_string()))),
        ["todo", "done", id] => todo_id(id).and_then(|id| {
            edit_todo(|t| if t.toggle(id) { Ok(tr("Done.").into()) } else { Err(tf("no item {}", &[&id])) })
        }),
        ["todo", "remove", id] => todo_id(id).and_then(|id| {
            edit_todo(|t| if t.remove(id) { Ok(tr("Removed.").into()) } else { Err(tf("no item {}", &[&id])) })
        }),
        ["todo", "clear-done"] => edit_todo(|t| Ok(tf("Removed {} finished.", &[&t.clear_done()]))),
        ["shortcut"] => Ok(shortcuts_text()),
        ["shortcut", "--json"] => serde_json::to_string(&config::load_prefs().shortcuts).map_err(|e| e.to_string()),
        ["shortcut", "add", "--name", name, "--target", target] => shortcut_add(name, target),
        ["shortcut", "remove", n] => shortcut_remove(n),
        ["world"] => Ok(config::load_prefs().world_clocks.join("\n")),
        ["world", "--json"] => serde_json::to_string(&config::load_prefs().world_clocks).map_err(|e| e.to_string()),
        ["world", "cities"] => Ok(islet_core::worldclock::CITIES.iter().map(|c| c.0).collect::<Vec<_>>().join("\n")),
        ["world", "cities", "--json"] => {
            serde_json::to_string(&islet_core::worldclock::CITIES.iter().map(|c| c.0).collect::<Vec<_>>())
                .map_err(|e| e.to_string())
        }
        ["world", "add", city @ ..] if !city.is_empty() => world(true, &city.join(" ")),
        ["world", "remove", city @ ..] if !city.is_empty() => world(false, &city.join(" ")),
        ["pro", ..] => Err(tr("Islet Pro is gone: everything it had is now free for everyone.").into()),
        ["performance"] => Ok(config::load_prefs().performance),
        ["performance", mode] => set_performance(mode),
        ["language"] => Ok(config::load_prefs().language),
        ["language", code] => set_language(code),
        ["key", "routes", "--clear"] => secrets::clear_routes_key().map(|()| "Removed.".into()),
        ["autostart", "on"] => autostart::set(true).map(|()| "Islet will start when you log in.".into()),
        ["autostart", "off"] => autostart::set(false).map(|()| "Islet will no longer start at login.".into()),
        ["status"] => Ok(status(false)),
        ["status", "--json"] => Ok(status(true)),
        ["update", "check"] => update_check(false, false),
        ["update", "check", "--json"] => update_check(true, false),
        ["update", "check", "--early"] => update_check(false, true),
        ["update", "check", "--early", "--json"] => update_check(true, true),
        ["alarm", "add", rest @ ..] => alarm_add(rest),
        ["alarm", "list"] => Ok(alarm_list(false)),
        ["alarm", "list", "--json"] => Ok(alarm_list(true)),
        ["alarm", verb @ ("remove" | "on" | "off"), id] => alarm_edit(verb, id),
        ["alarm", "stop"] => control::send(&Control::AlarmStop).map(|()| "Stopped.".into()),
        ["alarm", "snooze"] => control::send(&Control::AlarmSnooze).map(|()| "Snoozed for 9 minutes.".into()),
        ["wifi", "list", rest @ ..] => Ok(wifi_list(rest.contains(&"--scan"), rest.contains(&"--json"))),
        ["wifi", "connect", ssid] => wifi_connect(ssid, false),
        ["wifi", "connect", ssid, "--password-stdin"] => wifi_connect(ssid, true),
        ["bt", "list", rest @ ..] => Ok(bt_list(rest.contains(&"--json"))),
        ["wifi", state @ ("on" | "off")] => set_radio(Radio::Wifi, *state == "on"),
        ["bt", state @ ("on" | "off")] => set_radio(Radio::Bluetooth, *state == "on"),
        ["bt", verb @ ("connect" | "disconnect"), id] => conn::backend()
            .bt_set(id, *verb == "connect")
            .map(|()| format!("{}ed.", if *verb == "connect" { "Connect" } else { "Disconnect" })),
        ["timer", "start", rest @ ..] => parse_timer(rest).and_then(send_timer),
        ["timer", "pause"] => send_timer(TimerCommand::Pause),
        ["timer", "resume"] => send_timer(TimerCommand::Resume),
        ["timer", "stop"] => send_timer(TimerCommand::Stop),
        ["focus", "streak"] => Ok(streak_text(false)),
        ["focus", "streak", "--json"] => Ok(streak_text(true)),
        ["focus", rest @ ..] => parse_focus(rest).and_then(send_timer),
        ["weather"] => weather_now(),
        ["weather", "off"] => set_weather(None).map(|()| "Weather is off.".into()),
        ["weather", "search", rest @ ..] => weather_search(rest),
        ["weather", "set", "--lat", lat, "--lon", lon, "--name", name] => weather_set_exact(lat, lon, name),
        ["weather", "set", rest @ ..] if !rest.is_empty() => weather_set_search(rest),
        ["calendar"] => calendar_list(false),
        ["calendar", "--json"] => calendar_list(true),
        ["calendar", "set"] => calendar_set(),
        ["calendar", "on"] => set_switch("calendar", "on"),
        ["calendar", "off"] => set_switch("calendar", "off"),
        ["calendar", "clear"] => secrets::clear_calendar_url()
            .and_then(|()| set_switch("calendar", "off"))
            .map(|_| "Calendar link removed.".into()),
        ["activity", "start" | "update", id, rest @ ..] => {
            parse_activity(id, rest).and_then(|c| control::send(&Control::Activity(c)).map(|()| String::new()))
        }
        ["activity", "end", id] => control::send(&Control::ActivityEnd(id.to_string())).map(|()| String::new()),
        ["shelf"] => Ok(shelf_list(false)),
        ["shelf", "--json"] => Ok(shelf_list(true)),
        ["shelf", "clear"] => {
            config::save_shelf(&[]);
            let _ = control::send(&Control::ShelfChanged);
            Ok(tr("The shelf is empty.").into())
        }
        ["rules"] | ["rules", "hide"] => Ok(config::load_prefs().hide_with.join("\n")),
        ["rules", "hide", "--json"] => {
            serde_json::to_string(&config::load_prefs().hide_with).map_err(|e| e.to_string())
        }
        ["rules", "hide", verb @ ("add" | "remove"), app @ ..] if !app.is_empty() => {
            hide_with(*verb == "add", &app.join(" "))
        }
        ["clipboard", "exclude"] => Ok(config::load_prefs().clipboard_exclude.join("\n")),
        ["clipboard", "exclude", "--json"] => {
            serde_json::to_string(&config::load_prefs().clipboard_exclude).map_err(|e| e.to_string())
        }
        ["clipboard", "exclude", verb @ ("add" | "remove"), app @ ..] if !app.is_empty() => {
            clipboard_exclude(*verb == "add", &app.join(" "))
        }
        ["media", verb @ ("hide" | "show"), app @ ..] if !app.is_empty() => {
            media_exclude(*verb == "hide", &app.join(" "))
        }
        ["spotify", "login", client_id] => {
            providers::spotify::login(client_id).and_then(|m| set_switch("spotify", "on").map(|_| m))
        }
        ["spotify", "logout"] => secrets::clear_spotify()
            .and_then(|()| set_switch("spotify", "off"))
            .map(|_| "Unlinked from Spotify.".into()),
        ["spotify", "on"] => set_switch("spotify", "on"),
        ["spotify", "off"] => set_switch("spotify", "off"),
        ["set", key, value] => set_switch(key, value),
        ["prefs"] => Ok(prefs_text(false)),
        ["prefs", "--json"] => Ok(prefs_text(true)),
        ["quit"] => control::send(&Control::Quit).map(|()| "Closed.".into()),
        ["toggle"] => control::send(&Control::Toggle).map(|()| String::new()),
        ["caps-lock", state @ ("on" | "off")] => {
            control::send(&Control::CapsLock(*state == "on")).map(|()| String::new())
        }
        ["hotkey"] => {
            let h = config::load_prefs().hotkey;
            Ok(if h.is_empty() { "No shortcut.".into() } else { h })
        }
        ["hotkey", "off"] => set_hotkey(""),
        ["hotkey", which @ ("launcher" | "note")] => {
            let p = config::load_prefs();
            let h = if *which == "launcher" { p.launcher_hotkey } else { p.note_hotkey };
            Ok(if h.is_empty() { "No shortcut.".into() } else { h })
        }
        ["hotkey", which @ ("launcher" | "note"), "off"] => set_extra_hotkey(which, ""),
        ["hotkey", which @ ("launcher" | "note"), combo] => set_extra_hotkey(which, combo),
        ["look", "accent", name] => set_look(|p| {
            let (n, _) = islet_core::prefs::ACCENTS
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .ok_or_else(|| tf("accent is one of: {}", &[&accent_names()]))?;
            p.accent = (*n).into();
            Ok(tf("Accent: {}.", &[&n]))
        }),
        ["look", "style", name] => set_style(name),
        ["look", "shape", name] => set_choice(name, &islet_core::prefs::SHAPES, "shape", |p, v| p.shape = v),
        ["look", "motion", name] => set_choice(name, &islet_core::prefs::MOTIONS, "motion", |p, v| p.motion = v),
        ["look", "hud", name] => set_choice(name, &islet_core::prefs::HUD_STYLES, "hud", |p, v| p.hud_style = v),
        ["look", "control-centre", name] => {
            set_choice(name, &islet_core::prefs::CC_STYLES, "Control Centre", |p, v| p.cc_style = v)
        }
        ["look", "tint", "accent"] => set_look(|p| {
            p.tint.clear();
            Ok(tr("Tint: the accent colour.").into())
        }),
        ["look", "tint", hex] => set_look(|p| {
            let [r, g, b] = islet_core::prefs::parse_hex(hex).ok_or(tr("tint is a colour like #3a7bd5, or accent"))?;
            p.tint = format!("#{r:02x}{g:02x}{b:02x}");
            Ok(tf("Tint: {}.", &[&p.tint]))
        }),
        ["look", "photo", "none"] => set_look(|p| {
            p.cc_photo = false;
            if let Some(d) = config::dir() {
                let _ = std::fs::remove_file(d.join(islet_core::prefs::CC_PHOTO));
            }
            Ok(tr("No photo behind Control Centre.").into())
        }),
        ["look", "photo", "-"] => read_line("Paste the photo, base64-encoded, and press Enter:").and_then(|text| {
            let bytes = base64_decode(&text).ok_or(tr("that isn't base64"))?;
            set_photo(&bytes)
        }),
        ["look", "photo", file] => std::fs::read(file).map_err(|e| format!("{file}: {e}")).and_then(|b| set_photo(&b)),
        ["card", "order", "default"] => set_look(|p| {
            p.cc_order.clear();
            Ok(tr("Control Centre's buttons are in the usual order.").into())
        }),
        ["card", "order", list] => set_look(|p| {
            let ids: Vec<&str> = list.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            if let Some(bad) = ids.iter().find(|id| !islet_core::prefs::CC_BUTTONS.contains(id)) {
                return Err(tf("no such button: {} (one of: {})", &[&bad, &islet_core::prefs::CC_BUTTONS.join(", ")]));
            }
            p.cc_order = ids.iter().map(|s| s.to_string()).collect();
            Ok(tf("Order: {}.", &[&p.cc_order().join(", ")]))
        }),
        ["fonts"] => Ok(fonts_text()),
        ["fonts", "--json"] => serde_json::to_string(
            &islet_render::text::installed_fonts().into_iter().map(|f| f.family).collect::<Vec<_>>(),
        )
        .map_err(|e| e.to_string()),
        ["look", "font", "default"] => set_look(|p| {
            p.font.clear();
            p.font_files.clear();
            Ok(tr("The island uses its built-in font.").into())
        }),
        ["look", "font", name] => set_font(name),
        ["look", "clock", name] => set_choice(name, &islet_core::prefs::CLOCK_FACES, "clock", |p, v| p.clock_face = v),
        ["look", "hours", name] => set_choice(name, &islet_core::prefs::CLOCK_HOURS, "hours", |p, v| p.clock_hours = v),
        ["card"] => Ok(card_text()),
        ["card", show @ ("show" | "hide"), button] => set_look(|p| {
            p.set_card_button(button, *show == "show")?;
            Ok(format!("{button}: {}.", if *show == "show" { "shown" } else { "hidden" }))
        }),
        ["look", "position", name] => set_look(|p| {
            let place = islet_core::geometry::Placement::parse(name)
                .ok_or_else(|| tf("position is one of: {}", &[&islet_core::geometry::Placement::NAMES.join(", ")]))?;
            p.position = place.name().into();
            Ok(tf("Position: {}.", &[&place.name()]))
        }),
        ["look", "size", name, "--display", display] => set_look(|p| {
            if *name == "default" {
                p.display_sizes.remove(*display);
                return Ok(tf("{} uses the usual size.", &[&display]));
            }
            let (n, _) = islet_core::prefs::SIZES
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .ok_or(tr("size is small, medium, large or default"))?;
            if !crate::platform::displays().iter().any(|d| d == display) {
                return Err(tf("no display called “{}” (see `islet displays`)", &[&display]));
            }
            p.display_sizes.insert(display.to_string(), (*n).into());
            Ok(tf("Size on {}: {}.", &[&display, &n]))
        }),
        ["look", "size", name] => set_look(|p| {
            let (n, _) = islet_core::prefs::SIZES
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .ok_or(tr("size is small, medium or large"))?;
            p.size = (*n).into();
            Ok(tf("Size: {}.", &[&n]))
        }),
        ["places", rest @ ..] => places(rest),
        ["displays"] => Ok(crate::platform::displays().join("\n")),
        ["displays", "--json"] => Ok(serde_json::to_string(&crate::platform::displays()).unwrap_or_default()),
        ["look", "display", "all"] => set_look(|p| {
            p.display = islet_core::prefs::ALL_DISPLAYS.into();
            Ok(tr("An island shows on every display.").into())
        }),
        ["look", "display", "primary"] => set_look(|p| {
            p.display.clear();
            Ok(tr("The island shows on the primary display.").into())
        }),
        ["look", "display", name] => set_look(|p| {
            if !crate::platform::displays().iter().any(|d| d == name) {
                return Err(tf("no display called “{}” (see `islet displays`)", &[&name]));
            }
            p.display = name.to_string();
            Ok(tf("The island shows on {}.", &[&name]))
        }),
        ["look", "offset", px] => set_look(|p| {
            let v: u32 = px
                .parse()
                .ok()
                .filter(|v| *v <= islet_core::prefs::MAX_OFFSET)
                .ok_or_else(|| tf("offset is 0–{} px", &[&islet_core::prefs::MAX_OFFSET]))?;
            p.offset = v;
            Ok(tf("Offset: {} px.", &[&v]))
        }),
        ["hotkey", combo] => set_hotkey(combo),
        _ => Err(format!("unknown command\n\n{USAGE}")),
    })
}

pub fn parse_trip(args: &[&str]) -> Result<Trip, String> {
    let mut destination = Vec::new();
    let (mut origin, mut label, mut mode) = (None, String::new(), TravelMode::Drive);
    let mut place_id = None;
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        let mut value = |name: &str| it.next().copied().ok_or_else(|| tf("{} needs a value", &[&name]));
        match arg {
            "--from" => origin = Some(value("--from")?.to_string()),
            "--label" => label = value("--label")?.to_string(),
            "--place-id" => place_id = Some(value("--place-id")?.to_string()),
            "--mode" => {
                let m = value("--mode")?;
                mode = TravelMode::parse(m).ok_or_else(|| tf("unknown travel mode “{}”", &[&m]))?;
            }
            other if other.starts_with("--") => return Err(tf("unknown option {}", &[&other])),
            word => destination.push(word),
        }
    }
    let destination = destination.join(" ");
    if destination.trim().is_empty() {
        return Err(tr("say where to: islet nav start <destination> --from <origin>").into());
    }
    let origin = origin
        .filter(|o| !o.trim().is_empty())
        .ok_or(tr("say where from with --from (Islet has no location access; an address or “lat,lng” works)"))?;
    Ok(Trip { label, destination, origin, mode, place_id })
}

fn start_trip(trip: Trip) -> Result<String, String> {
    let title = trip.title().to_string();
    match control::send(&Control::NavStart(trip.clone())) {
        Ok(()) => Ok(tf("Showing the trip to {} on the island.", &[&title])),
        Err(_) => {
            // Not running: save it so the island shows it when it starts.
            config::save_trip(Some(&trip));
            Ok(tf("Saved the trip to {}; it will show when Islet starts.", &[&title]))
        }
    }
}

fn stop_trip() -> Result<String, String> {
    if control::send(&Control::NavStop).is_err() {
        config::save_trip(None);
    }
    Ok(tr("Stopped.").into())
}

pub fn parse_alarm(args: &[&str], id: u32) -> Result<Alarm, String> {
    let mut words = Vec::new();
    let (mut label, mut days) = (String::new(), 0u8);
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        let mut value = |name: &str| it.next().copied().ok_or_else(|| tf("{} needs a value", &[&name]));
        match arg {
            "--label" => label = value("--label")?.to_string(),
            "--days" => {
                let d = value("--days")?;
                days =
                    alarm::parse_days(d).ok_or_else(|| tf("unknown days “{}” (try weekdays or mon,wed,fri)", &[&d]))?;
            }
            other if other.starts_with("--") => return Err(tf("unknown option {}", &[&other])),
            w => words.push(w),
        }
    }
    let time = words.join(" ");
    let (hour, minute) =
        alarm::parse_time(&time).ok_or_else(|| tf("say when: islet alarm add 7:30 (not “{}”)", &[&time]))?;
    Ok(Alarm { id, hour, minute, label, days, enabled: true })
}

/// Tell a running island to reload alarms.json (fine if none is running).
fn alarms_changed() {
    let _ = control::send(&Control::AlarmsChanged);
}

fn alarm_add(args: &[&str]) -> Result<String, String> {
    let mut alarms = config::load_alarms();
    let id = alarms.iter().map(|a| a.id).max().unwrap_or(0) + 1;
    let a = parse_alarm(args, id)?;
    let msg = format!(
        "Alarm {id} set for {} ({}){}.",
        alarm::format_hm(a.hour, a.minute, true),
        alarm::describe_days(a.days).to_lowercase(),
        if a.label.is_empty() { String::new() } else { format!(": {}", a.label) }
    );
    alarms.push(a);
    config::save_alarms(&alarms)?;
    alarms_changed();
    Ok(msg)
}

fn alarm_list(json: bool) -> String {
    let alarms = config::load_alarms();
    if json {
        return serde_json::to_string(&alarms).unwrap_or_else(|_| "[]".into());
    }
    if alarms.is_empty() {
        return "No alarms. Add one with: islet alarm add 7:30".into();
    }
    alarms
        .iter()
        .map(|a| {
            format!(
                "{:>3}  {}  {:<14} {}{}",
                a.id,
                alarm::format_hm(a.hour, a.minute, true),
                alarm::describe_days(a.days),
                a.title(),
                if a.enabled { "" } else { "  (off)" }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn alarm_edit(verb: &str, id: &str) -> Result<String, String> {
    let id: u32 = id.parse().map_err(|_| format!("{id:?} is not an alarm number (see islet alarm list)"))?;
    let mut alarms = config::load_alarms();
    let pos = alarms.iter().position(|a| a.id == id).ok_or_else(|| tf("no alarm {}", &[&id]))?;
    let msg = match verb {
        "remove" => {
            alarms.remove(pos);
            format!("Removed alarm {id}.")
        }
        on => {
            alarms[pos].enabled = on == "on";
            format!("Alarm {id} turned {on}.")
        }
    };
    config::save_alarms(&alarms)?;
    alarms_changed();
    Ok(msg)
}

fn set_weather(place: Option<islet_core::prefs::Place>) -> Result<(), String> {
    let mut p = config::load_prefs();
    p.weather = place;
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(())
}

fn weather_set_exact(lat: &str, lon: &str, name: &str) -> Result<String, String> {
    let lat = lat.parse::<f64>().map_err(|_| format!("{lat:?} isn't a latitude"))?;
    let lon = lon.parse::<f64>().map_err(|_| format!("{lon:?} isn't a longitude"))?;
    set_weather(Some(islet_core::prefs::Place { name: name.to_string(), lat, lon }))?;
    Ok(tf("Weather for {}.", &[&name]))
}

fn weather_set_search(words: &[&str]) -> Result<String, String> {
    let q = words.join(" ");
    let place = providers::weather::search(&q)?.into_iter().next().ok_or_else(|| tf("no place called “{}”", &[&q]))?;
    let name = place.name.clone();
    set_weather(Some(place))?;
    Ok(tf("Weather for {}.", &[&name]))
}

fn weather_now() -> Result<String, String> {
    let p = config::load_prefs();
    let place = p.weather.ok_or(tr("Weather is off. Turn it on with: islet weather set <city>"))?;
    let w = providers::weather::fetch(&place)?;
    let t = |c| islet_core::weather::format_temp(c, p.fahrenheit);
    let range = match (w.high_c, w.low_c) {
        (Some(h), Some(l)) => format!(" (high {}, low {})", t(h), t(l)),
        _ => String::new(),
    };
    Ok(format!(
        "{}: {}, {}{}. Weather data by Open-Meteo.com",
        w.place,
        t(w.temp_c),
        islet_core::weather::describe(w.sky),
        range
    ))
}

fn weather_search(args: &[&str]) -> Result<String, String> {
    let json = args.contains(&"--json");
    let q: Vec<&str> = args.iter().copied().filter(|a| *a != "--json").collect();
    if q.is_empty() {
        return Err(tr("search for what? islet weather search Kampala").into());
    }
    let places = providers::weather::search(&q.join(" "))?;
    if json {
        return Ok(serde_json::to_string(&places).unwrap_or_default());
    }
    Ok(if places.is_empty() {
        "No places found.".into()
    } else {
        places.iter().map(|p| format!("{}  ({:.3}, {:.3})", p.name, p.lat, p.lon)).collect::<Vec<_>>().join("\n")
    })
}

fn calendar_set() -> Result<String, String> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        eprintln!("Paste your calendar's private iCal (ICS) link and press Enter:");
    }
    let mut link = String::new();
    std::io::stdin().read_line(&mut link).map_err(|e| e.to_string())?;
    let link = link.trim();
    if !(link.starts_with("https://") || link.starts_with("webcal://")) {
        return Err(tr("that doesn't look like a calendar link (it should start with https:// or webcal://)").into());
    }
    secrets::set_calendar_url(link)?;
    set_switch("calendar", "on")?;
    Ok(tr("Saved to the OS keychain; calendar is on.").into())
}

fn calendar_list(json: bool) -> Result<String, String> {
    let events = providers::calendar::fetch()?;
    let off = crate::clock::utc_offset();
    if json {
        let list: Vec<_> = events
            .iter()
            .map(|e| serde_json::json!({ "summary": e.summary, "start": e.start, "end": e.end, "allDay": e.all_day, "location": e.location }))
            .collect();
        return Ok(serde_json::to_string(&list).unwrap_or_default());
    }
    if events.is_empty() {
        return Ok(tr("No events in the next week.").into());
    }
    Ok(events
        .iter()
        .take(15)
        .map(|e| {
            let days = (e.start + off).div_euclid(86_400);
            let (y, m, d) = islet_core::calendar::civil_from_days(days);
            let secs = (e.start + off).rem_euclid(86_400);
            let when =
                if e.all_day { "all day".to_string() } else { format!("{:02}:{:02}", secs / 3600, secs / 60 % 60) };
            format!("{y}-{m:02}-{d:02} {when:>7}  {}", e.summary)
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

pub fn parse_activity(id: &str, args: &[&str]) -> Result<islet_core::activity::Custom, String> {
    if id.is_empty() || id.starts_with('-') || id.contains(['\t', '\n']) {
        return Err(tr("give the activity an id: islet activity start build --title Build").into());
    }
    let mut c = islet_core::activity::Custom {
        id: id.into(),
        title: String::new(),
        subtitle: String::new(),
        progress: None,
        color: None,
        open: None,
        image: None,
    };
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        let mut value = |name: &str| it.next().copied().ok_or_else(|| tf("{} needs a value", &[&name]));
        match arg {
            "--title" => c.title = value("--title")?.into(),
            "--subtitle" => c.subtitle = value("--subtitle")?.into(),
            "--open" => c.open = Some(value("--open")?.into()),
            "--progress" => {
                let v = value("--progress")?;
                let p: f32 =
                    v.trim_end_matches('%').parse().map_err(|_| format!("{v:?} isn't a number from 0 to 100"))?;
                c.progress = Some((p / 100.0).clamp(0.0, 1.0));
            }
            "--color" => {
                let v = value("--color")?.trim_start_matches('#');
                let n = u32::from_str_radix(v, 16).ok().filter(|_| v.len() == 6).ok_or(tr("--color takes #rrggbb"))?;
                c.color = Some([(n >> 16) as u8, (n >> 8) as u8, n as u8]);
            }
            o => return Err(tf("unknown option {}", &[&o])),
        }
    }
    if c.title.trim().is_empty() {
        c.title = c.id.clone();
    }
    Ok(c)
}

fn shelf_list(json: bool) -> String {
    let items = config::load_shelf();
    if json {
        return serde_json::to_string(&items).unwrap_or_default();
    }
    if items.is_empty() {
        return "The shelf is empty. Drag files onto the island to keep them handy.".into();
    }
    items.iter().map(|i| i.path.clone()).collect::<Vec<_>>().join("\n")
}

fn media_exclude(hide: bool, app: &str) -> Result<String, String> {
    let mut p = config::load_prefs();
    p.media_exclude.retain(|x| !x.eq_ignore_ascii_case(app));
    if hide {
        p.media_exclude.push(app.to_string());
    }
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(if hide { format!("Now Playing from {app} is hidden.") } else { format!("Now Playing from {app} shows again.") })
}

fn prefs_changed() {
    let _ = control::send(&Control::PrefsChanged);
}

/// Destination suggestions from Places Autocomplete (New), billed to the
/// user's own key (the same one as Routes; Places API (New) must be
/// enabled for it). Only on request: nothing is cached.
fn places(args: &[&str]) -> Result<String, String> {
    let (mut words, mut json, mut session) = (Vec::new(), false, None);
    let mut it = args.iter();
    while let Some(&a) = it.next() {
        match a {
            "--json" => json = true,
            "--session" => session = Some(*it.next().ok_or(tr("--session needs a value"))?),
            o if o.starts_with("--") => return Err(tf("unknown option {}", &[&o])),
            w => words.push(w),
        }
    }
    let input = words.join(" ");
    if input.trim().chars().count() < 3 {
        return Ok(if json { "[]".into() } else { String::new() });
    }
    let key = secrets::routes_key()?;
    let mut resp = crate::net::agent()
        .post(islet_core::nav::PLACES_ENDPOINT)
        .header("X-Goog-Api-Key", &key)
        .header("X-Goog-FieldMask", islet_core::nav::PLACES_FIELD_MASK)
        .header("Content-Type", "application/json")
        .config()
        .http_status_as_error(false)
        .build()
        .send(islet_core::nav::autocomplete_body(&input, session).to_string())
        .map_err(|e| tf("network: {}", &[&e]))?;
    let body = resp.body_mut().read_to_string().map_err(|e| tf("network: {}", &[&e]))?;
    let list = islet_core::nav::parse_autocomplete(&body)?;
    if json {
        return serde_json::to_string(&list).map_err(|e| e.to_string());
    }
    let mut lines: Vec<String> = list.iter().map(|p| format!("{}  ({})", p.full, p.place_id)).collect();
    lines.push("Powered by Google".into());
    Ok(lines.join("\n"))
}

fn accent_names() -> String {
    islet_core::prefs::ACCENTS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}

fn set_look(f: impl FnOnce(&mut islet_core::prefs::IslandPrefs) -> Result<String, String>) -> Result<String, String> {
    let mut p = config::load_prefs();
    let msg = f(&mut p)?;
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(msg)
}

/// The installed font families, one a line.
fn fonts_text() -> String {
    let fonts = islet_render::text::installed_fonts();
    if fonts.is_empty() {
        return "No installed fonts found.".into();
    }
    fonts.into_iter().map(|f| f.family).collect::<Vec<_>>().join("\n")
}

/// Use an installed font for the island's text: its files are found now,
/// so the island reads just those (it never scans all the fonts itself).
fn set_font(name: &str) -> Result<String, String> {
    let fonts = islet_render::text::installed_fonts();
    let Some(font) = fonts.iter().find(|f| f.family.eq_ignore_ascii_case(name)) else {
        return Err(tf("“{}” isn't installed (islet fonts lists the fonts you have)", &[&name]));
    };
    let family = font.family.clone();
    let files = font.files.iter().map(|p| p.display().to_string()).collect();
    set_look(move |p| {
        p.font = family.clone();
        p.font_files = files;
        Ok(tf("The island's text is in {}.", &[&family]))
    })
}

fn set_hotkey(combo: &str) -> Result<String, String> {
    let label = if combo.is_empty() { String::new() } else { islet_core::hotkey::Hotkey::parse(combo)?.label() };
    let mut p = config::load_prefs();
    p.hotkey = label.clone();
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(if label.is_empty() { "Shortcut removed.".into() } else { format!("{label} opens and closes the island.") })
}

/// Add an app the island steps aside for, or take it off the list.
fn hide_with(add: bool, app: &str) -> Result<String, String> {
    let app = app.trim();
    if app.is_empty() || app.len() > 60 {
        return Err(tr("name the app (up to 60 characters)").into());
    }
    let mut p = config::load_prefs();
    p.hide_with.retain(|x| !x.eq_ignore_ascii_case(app));
    if add {
        p.hide_with.push(app.to_string());
    }
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(if add {
        format!("The island steps aside while {app} is in front.")
    } else {
        format!("The island stays while {app} is in front.")
    })
}

/// Add an app to the clipboard history's exclude list, or take it off.
fn clipboard_exclude(add: bool, app: &str) -> Result<String, String> {
    let app = app.trim();
    if app.is_empty() || app.len() > 60 {
        return Err(tr("name the app (up to 60 characters)").into());
    }
    let mut p = config::load_prefs();
    p.clipboard_exclude.retain(|x| !x.eq_ignore_ascii_case(app));
    if add {
        p.clipboard_exclude.push(app.to_string());
    }
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(if add { format!("Copies from {app} won't be kept.") } else { format!("Copies from {app} will be kept.") })
}

/// The launcher's or the quick note's shortcut.
fn set_extra_hotkey(which: &str, combo: &str) -> Result<String, String> {
    let label = if combo.is_empty() { String::new() } else { islet_core::hotkey::Hotkey::parse(combo)?.label() };
    let mut p = config::load_prefs();
    // One combination does one thing.
    let taken = [&p.hotkey, &p.launcher_hotkey, &p.note_hotkey];
    let mine = if which == "launcher" { &p.launcher_hotkey } else { &p.note_hotkey };
    if !label.is_empty() && taken.iter().any(|t| **t == label) && *mine != label {
        return Err(tf("{} is already one of Islet's shortcuts", &[&label]));
    }
    if which == "launcher" {
        p.launcher_hotkey = label.clone();
    } else {
        p.note_hotkey = label.clone();
    }
    config::save_prefs(&p)?;
    prefs_changed();
    let does = if which == "launcher" { "opens the launcher" } else { "opens a quick note" };
    Ok(if label.is_empty() { "Shortcut removed.".into() } else { format!("{label} {does}.") })
}

fn set_switch(key: &str, value: &str) -> Result<String, String> {
    let on = islet_core::prefs::parse_on_off(value).ok_or_else(|| tf("say on or off, not “{}”", &[&value]))?;
    // Power saver used to be a switch: it is a Performance mode now.
    if key == "power-saver" {
        return set_performance(if on { "saver" } else { "auto" });
    }
    let mut p = config::load_prefs();
    p.set_switch(key, on)?;
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(format!("{key} is {}.", if on { "on" } else { "off" }))
}

fn prefs_text(json: bool) -> String {
    let p = config::load_prefs();
    if json {
        return serde_json::to_string(&p).unwrap_or_default();
    }
    let mut lines: Vec<String> = islet_core::prefs::SWITCHES
        .iter()
        .map(|k| format!("{k} {}", if p.switch(k).unwrap_or(false) { "on" } else { "off" }))
        .collect();
    lines.push(format!("weather {}", p.weather.as_ref().map_or("off".to_string(), |w| w.name.clone())));
    lines.join("\n")
}

fn duration(s: &str) -> Result<f64, String> {
    timer::parse_duration(s).ok_or_else(|| tf("“{}” isn't a duration (try 25m, 1h30m, 90s or 1:30)", &[&s]))
}

pub fn parse_timer(args: &[&str]) -> Result<TimerCommand, String> {
    let (mut secs, mut label) = (None, String::new());
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--label" => label = it.next().ok_or(tr("--label needs a value"))?.to_string(),
            o if o.starts_with("--") => return Err(tf("unknown option {}", &[&o])),
            d => secs = Some(duration(d)?),
        }
    }
    Ok(TimerCommand::Start { secs: secs.ok_or(tr("how long? islet timer start 25m"))?, label })
}

/// The focus streak (focus.json), as a sentence or as JSON for Settings.
fn streak_text(json: bool) -> String {
    let s: islet_core::streak::Streak = config::load_json("focus.json").unwrap_or_default();
    let today = islet_core::streak::day_of(crate::clock::epoch() as i64, crate::clock::utc_offset());
    if json {
        return serde_json::json!({
            "days": s.current(today),
            "today": s.done_on(today),
            "best": s.best,
            "rounds": s.rounds,
        })
        .to_string();
    }
    s.describe(today)
}

pub fn parse_focus(args: &[&str]) -> Result<TimerCommand, String> {
    let (mut work, mut brk, mut rounds) = (25.0 * 60.0, 5.0 * 60.0, 4u32);
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        let mut value = |name: &str| it.next().copied().ok_or_else(|| tf("{} needs a value", &[&name]));
        match arg {
            "--work" => work = duration(value("--work")?)?,
            "--break" => brk = duration(value("--break")?)?,
            "--rounds" => {
                rounds = value("--rounds")?
                    .parse()
                    .ok()
                    .filter(|r| (1..=12).contains(r))
                    .ok_or(tr("--rounds takes 1 to 12"))?
            }
            o => return Err(tf("unknown option {}", &[&o])),
        }
    }
    Ok(TimerCommand::Focus { work, brk, rounds })
}

fn send_timer(cmd: TimerCommand) -> Result<String, String> {
    let msg = match &cmd {
        TimerCommand::Start { secs, .. } => format!("Timer set for {}.", timer::format_countdown(*secs)),
        TimerCommand::Focus { work, brk, rounds } => format!(
            "Focus: {} rounds of {} with {} breaks.",
            rounds,
            timer::format_countdown(*work),
            timer::format_countdown(*brk)
        ),
        TimerCommand::Pause => "Paused.".into(),
        TimerCommand::Resume => "Resumed.".into(),
        TimerCommand::Stop => "Stopped.".into(),
    };
    control::send(&Control::Timer(cmd)).map(|()| msg)
}

fn wifi_list(scan: bool, json: bool) -> String {
    let w = conn::backend().wifi(scan);
    if json {
        let nets: Vec<_> = w
            .networks
            .iter()
            .map(|n| serde_json::json!({ "ssid": n.ssid, "strength": n.strength, "secure": n.secure, "known": n.known, "active": n.active }))
            .collect();
        return serde_json::json!({ "available": w.available, "current": w.current, "networks": nets, "note": w.note })
            .to_string();
    }
    let mut lines: Vec<String> = w
        .networks
        .iter()
        .map(|n| {
            format!(
                "{} {:>3}%  {}{}",
                if n.active { "*" } else { " " },
                n.strength,
                n.ssid,
                if n.secure && !n.known { "  (password)" } else { "" }
            )
        })
        .collect();
    if let Some(note) = w.note {
        lines.push(note);
    }
    if lines.is_empty() {
        lines.push("No networks found.".into());
    }
    lines.join("\n")
}

fn wifi_connect(ssid: &str, password_stdin: bool) -> Result<String, String> {
    let password = if password_stdin {
        let mut pw = String::new();
        std::io::stdin().read_line(&mut pw).map_err(|e| e.to_string())?;
        let pw = pw.trim_end_matches(['\r', '\n']).to_string();
        (!pw.is_empty()).then_some(pw)
    } else {
        None
    };
    match conn::backend().wifi_connect(ssid, password.as_deref()) {
        Ok(()) => Ok(tf("Connected to {}.", &[&ssid])),
        Err(ConnectError::NeedsPassword) => Err(tf("{} needs a password (use --password-stdin)", &[&ssid])),
        Err(ConnectError::Failed(e)) => Err(e),
    }
}

fn set_radio(radio: Radio, on: bool) -> Result<String, String> {
    conn::backend().set_power(radio, on).map(|()| format!("{} is {}.", radio.name(), if on { "on" } else { "off" }))
}

fn bt_list(json: bool) -> String {
    let b = conn::backend().bluetooth();
    if json {
        let devs: Vec<_> = b
            .devices
            .iter()
            .map(|d| serde_json::json!({ "id": d.id, "name": d.name, "connected": d.connected }))
            .collect();
        return serde_json::json!({ "available": b.available, "powered": b.powered, "canConnect": b.can_connect, "devices": devs, "note": b.note })
            .to_string();
    }
    let mut lines: Vec<String> =
        b.devices.iter().map(|d| format!("{} {}  ({})", if d.connected { "*" } else { " " }, d.name, d.id)).collect();
    if let Some(note) = b.note {
        lines.push(note);
    }
    if lines.is_empty() {
        lines.push("No paired devices.".into());
    }
    lines.join("\n")
}

fn status(json: bool) -> String {
    let running = control::send(&Control::Ping).is_ok();
    let autostart = autostart::is_on();
    let key = secrets::routes_key().is_ok();
    let trip = config::load_trip();
    if json {
        return serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "running": running,
            "autostart": autostart,
            "routesKey": key,
            "trip": trip,
            "alarms": config::load_alarms(),
            "spotifyLinked": providers::spotify::linked(),
        })
        .to_string();
    }
    let yes = |b: bool| if b { "yes" } else { "no" };
    format!(
        "Running: {}\nStarts at login: {}\nGoogle Routes key: {}\nTrip: {}",
        yes(running),
        yes(autostart),
        if key { "saved" } else { "not set" },
        trip.as_ref().map_or("none".to_string(), |t| format!("{} (from {})", t.title(), t.origin))
    )
}

fn update_check(json: bool, early: bool) -> Result<String, String> {
    let current = env!("CARGO_PKG_VERSION");
    // Early builds: pre-releases count too.
    let (latest, url) = if early { net::newest_release()? } else { net::latest_release()? };
    let newer = islet_core::version::is_newer(&latest, current);
    Ok(if json {
        serde_json::json!({ "current": current, "latest": latest, "newer": newer, "url": url }).to_string()
    } else if newer {
        format!("Islet {latest} is available (you have {current}): {url}")
    } else {
        format!("Islet {current} is up to date.")
    })
}

/// Full, light, Power saver, or auto (see `islet_core::limits`).
fn set_performance(mode: &str) -> Result<String, String> {
    let modes = islet_core::limits::MODES;
    let mode = modes
        .iter()
        .find(|m| m.eq_ignore_ascii_case(mode))
        .ok_or_else(|| tf("performance is one of: {}", &[&modes.join(", ")]))?;
    set_look(|p| {
        p.performance = (*mode).into();
        Ok(match *mode {
            "full" => "Performance: full.",
            "light" => "Performance: light.",
            "saver" => "Power saver is on.",
            _ => "Performance: automatic.",
        }
        .into())
    })
}

fn set_language(code: &str) -> Result<String, String> {
    let langs = islet_core::i18n::LANGUAGES;
    let (code, name) = langs
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .ok_or_else(|| tf("language is one of: {}", &[&langs.map(|(c, _)| c).join(", ")]))?;
    set_look(|p| {
        p.language = (*code).into();
        Ok(tf("Language: {}.", &[&name]))
    })
}

/// The clock card's buttons and whether each shows.
fn card_text() -> String {
    let p = config::load_prefs();
    islet_core::prefs::CARD_BUTTONS
        .iter()
        .map(|(id, name)| format!("{id:<11} {:<7} {name}", if p.hides(id) { "hidden" } else { "shown" }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the island is made of.
fn set_style(name: &str) -> Result<String, String> {
    let styles = islet_core::prefs::STYLES;
    let style = styles
        .iter()
        .find(|s| s.eq_ignore_ascii_case(name))
        .ok_or_else(|| tf("style is one of: {}", &[&styles.join(", ")]))?;
    set_look(|p| {
        p.style = (*style).into();
        Ok(tf("Style: {}.", &[&style]))
    })
}

/// Set one of a few named looks.
fn set_choice(
    name: &str,
    choices: &[&str],
    what: &str,
    set: impl FnOnce(&mut islet_core::prefs::IslandPrefs, String),
) -> Result<String, String> {
    let choice = choices
        .iter()
        .find(|c| c.eq_ignore_ascii_case(name))
        .ok_or_else(|| tf("{} is one of: {}", &[&what, &choices.join(", ")]))?;
    set_look(|p| {
        set(p, (*choice).to_string());
        Ok(format!("{what}: {choice}."))
    })
}

fn shortcuts_text() -> String {
    let list = config::load_prefs().shortcuts;
    if list.is_empty() {
        return "No shortcuts.".into();
    }
    list.iter()
        .enumerate()
        .map(|(i, s)| format!("{:>2}  {}  →  {}", i + 1, s.name, s.target))
        .collect::<Vec<_>>()
        .join("\n")
}

fn shortcut_add(name: &str, target: &str) -> Result<String, String> {
    use islet_core::prefs::{Shortcut, MAX_SHORTCUTS};
    let s = Shortcut::new(name, target)?;
    let mut p = config::load_prefs();
    if p.shortcuts.len() >= MAX_SHORTCUTS {
        return Err(tf("You can have up to {} shortcuts. Remove one first.", &[&MAX_SHORTCUTS]));
    }
    p.shortcuts.push(s);
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(tr("Added.").into())
}

/// Remove shortcut number `n` (1-based, as listed).
fn shortcut_remove(n: &str) -> Result<String, String> {
    let mut p = config::load_prefs();
    let i = n.parse::<usize>().ok().filter(|i| (1..=p.shortcuts.len()).contains(i));
    let i = i.ok_or_else(|| tf("“{}” isn't one of your shortcuts (see: islet shortcut)", &[&n]))?;
    p.shortcuts.remove(i - 1);
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(tr("Removed.").into())
}

fn load_todo() -> islet_core::todo::Todo {
    config::load_json("todo.json").unwrap_or_default()
}

fn todo_id(s: &str) -> Result<u32, String> {
    s.parse().map_err(|_| format!("{s:?} isn't an item number (see: islet todo)"))
}

fn load_timetable() -> islet_core::timetable::Timetable {
    config::load_json("timetable.json").unwrap_or_default()
}

/// Change the class timetable, save it and tell the island.
fn edit_timetable(
    f: impl FnOnce(&mut islet_core::timetable::Timetable) -> Result<String, String>,
) -> Result<String, String> {
    let mut t = load_timetable();
    let msg = f(&mut t)?;
    config::save_json("timetable.json", &t)?;
    prefs_changed();
    Ok(msg)
}

/// `islet class add mon 9:00 10:00 "Maths" [--room "Room 4"]`.
fn class_add(day: &str, start: &str, end: &str, name: &str, rest: &[&str]) -> Result<String, String> {
    use islet_core::timetable::{parse_day, DAY_NAMES};
    let d = parse_day(day).ok_or_else(|| tf("“{}” isn't a day (mon, tue, wed, thu, fri, sat or sun)", &[&day]))?;
    let minutes = |s: &str| {
        islet_core::alarm::parse_time(s)
            .map(|(h, m)| u16::from(h) * 60 + u16::from(m))
            .ok_or_else(|| tf("“{}” isn't a time (try 9:00 or 2:30pm)", &[&s]))
    };
    let (start, end) = (minutes(start)?, minutes(end)?);
    let room = match rest {
        [] => "",
        ["--room", r] => r,
        _ => return Err(tr("after the name, only --room <where> is understood").into()),
    };
    if name.starts_with('-') {
        return Err(tr("the lesson's name can't start with “-”").into());
    }
    edit_timetable(|t| {
        t.add(d, start, end, name, room)?;
        Ok(tf("Added {} on {}.", &[&name.trim(), &DAY_NAMES[d as usize]]))
    })
}

fn class_remove(n: &str) -> Result<String, String> {
    let i: usize = n.parse().ok().filter(|i| *i >= 1).ok_or(tr("say which lesson by its number (see: islet class)"))?;
    edit_timetable(
        |t| if t.remove(i - 1) { Ok(tr("Removed.").into()) } else { Err(tf("there is no lesson {}", &[&i])) },
    )
}

fn class_text() -> String {
    use islet_core::timetable::DAY_NAMES;
    let t = load_timetable();
    if t.lessons.is_empty() {
        return "No lessons yet. Add one with: islet class add mon 9:00 10:00 \"Maths\" --room \"Room 4\"".into();
    }
    let h24 = crate::clock::prefers_24h();
    let hm = |m: u16| islet_core::alarm::format_hm((m / 60) as u8, (m % 60) as u8, h24);
    t.lessons
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let room = if l.room.is_empty() { String::new() } else { format!(" ({})", l.room) };
            format!("{:>3}  {:<9} {}–{}  {}{room}", i + 1, DAY_NAMES[l.day as usize], hm(l.start), hm(l.end), l.name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where the phone link listens (phone.json): the port the QR code named.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct PhoneFile {
    port: u16,
}

pub fn phone_port() -> u16 {
    config::load_json::<PhoneFile>("phone.json")
        .map(|f| f.port)
        .filter(|p| *p != 0)
        .unwrap_or(crate::providers::phone::PORT)
}

/// The QR code for a text, as rows of '1' (dark) and '0'.
fn qr_rows(text: &str) -> Result<Vec<String>, String> {
    let qr =
        qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).map_err(|_| "too long for a QR code")?;
    let n = qr.size();
    Ok((0..n).map(|y| (0..n).map(|x| if qr.get_module(x, y) { '1' } else { '0' }).collect()).collect())
}

/// Pair a phone: make the key if there is none (or a new one),
/// switch the link on, and show what the phone must scan.
fn phone_pair(new_key: bool, json: bool) -> Result<String, String> {
    use islet_core::phone::{Pairing, KEY_LEN};
    let key = match secrets::phone_key().filter(|_| !new_key) {
        Some(k) => k,
        None => {
            let mut k = [0u8; KEY_LEN];
            getrandom::fill(&mut k).map_err(|e| e.to_string())?;
            secrets::set_phone_key(&k)?;
            k
        }
    };
    // Settle on a port the phone can be told: the usual one, or the next free.
    let port = match crate::providers::phone::bind(phone_port()) {
        Some((_, port)) => port,
        // Taken, most likely by the island already listening there.
        None => phone_port(),
    };
    config::save_json("phone.json", &PhoneFile { port })?;
    let hosts = crate::providers::phone::local_addresses();
    if hosts.is_empty() {
        return Err(tr("This computer isn't on a network. Join the Wi-Fi your phone is on, then pair again.").into());
    }
    let name = match config::computer_name() {
        n if n.is_empty() => "My computer".to_string(),
        n => n,
    };
    let uri = Pairing { hosts: hosts.clone(), port, key, name }.to_uri();
    let mut p = config::load_prefs();
    p.phone = true;
    config::save_prefs(&p)?;
    prefs_changed();
    let rows = qr_rows(&uri)?;
    if json {
        return Ok(serde_json::json!({ "uri": uri, "rows": rows, "hosts": hosts, "port": port }).to_string());
    }
    // Two rows of the code per line of text, with a quiet border.
    let dark = |x: usize, y: usize| rows.get(y).and_then(|r| r.as_bytes().get(x)).is_some_and(|c| *c == b'1');
    let n = rows.len();
    let mut out = String::from("Scan this with the Islet app on your phone (same Wi-Fi):\n\n");
    for y in (0..n + 2).step_by(2) {
        out.push_str("  ");
        for x in 0..n + 2 {
            let (top, bottom) = (x > 0 && y > 0 && dark(x - 1, y - 1), x > 0 && dark(x - 1, y));
            out.push(match (top, bottom) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                (false, false) => '█',
            });
        }
        out.push('\n');
    }
    out.push_str(&format!("\nOr paste this into the app:\n{uri}\n\nKeep it private: it holds the pairing key."));
    Ok(out)
}

/// The plugins found, whether each can run, and whether they're switched on.
fn plugins_text() -> String {
    let Some(folder) = crate::providers::plugins::folder() else { return "No settings folder.".into() };
    let found = crate::providers::plugins::scan(&folder);
    let on = config::load_prefs().plugins;
    let mut lines = vec![format!(
        "Plugins are {} (islet set plugins on|off). Folder: {}",
        if on { "on" } else { "off" },
        folder.display()
    )];
    if found.is_empty() {
        lines.push("No plugins yet: add a folder with a plugin.json (see docs/plugins.md).".into());
    }
    for (i, f) in found.iter().enumerate() {
        let name = f.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        lines.push(match &f.manifest {
            Ok(m) if i < islet_core::plugin::MAX_PLUGINS => format!("  {name}: {} (every {} s)", m.name, m.every),
            Ok(m) => format!("  {name}: {} — not run: at most {} plugins", m.name, islet_core::plugin::MAX_PLUGINS),
            Err(e) => format!("  {name}: can't run — {e}"),
        });
    }
    lines.join("\n")
}

fn plugins_json() -> String {
    let folder = crate::providers::plugins::folder();
    let found = folder.as_deref().map(crate::providers::plugins::scan).unwrap_or_default();
    let list: Vec<serde_json::Value> = found
        .iter()
        .map(|f| {
            let folder = f.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match &f.manifest {
                Ok(m) => serde_json::json!({ "folder": folder, "name": m.name, "every": m.every }),
                Err(e) => serde_json::json!({ "folder": folder, "error": e }),
            }
        })
        .collect();
    serde_json::json!({
        "on": config::load_prefs().plugins,
        "folder": folder.map(|p| p.display().to_string()),
        "plugins": list,
    })
    .to_string()
}

/// The open windows, one a line: the id `islet windows focus` takes, the
/// app, and the title.
fn windows_text(list: &[crate::switcher::OpenWindow]) -> String {
    if list.is_empty() {
        return "No windows are open.".into();
    }
    list.iter().map(|w| format!("{}\t{} — {}", w.id, w.app, w.title)).collect::<Vec<_>>().join("\n")
}

fn phone_status(json: bool) -> String {
    let paired = secrets::phone_key().is_some();
    let on = config::load_prefs().phone && paired;
    let (hosts, port) = (crate::providers::phone::local_addresses(), phone_port());
    if json {
        return serde_json::json!({ "paired": paired, "on": on, "hosts": hosts, "port": port }).to_string();
    }
    match (paired, on) {
        (false, _) => "No phone is paired. Pair one with: islet phone pair".into(),
        (true, false) => "A phone is paired, but the link is off. Turn it on with: islet set phone on".into(),
        (true, true) => format!("Listening for your phone on {} port {port}.", hosts.join(", ")),
    }
}

fn phone_unpair() -> Result<String, String> {
    secrets::clear_phone_key()?;
    let mut p = config::load_prefs();
    p.phone = false;
    config::save_prefs(&p)?;
    config::remove("phone.json");
    prefs_changed();
    Ok(tr("Unpaired. The old code no longer works; forget this computer in the phone app too.").into())
}

/// The quick-notes file: "Islet notes.txt" in Documents (or the home
/// folder when there is no Documents). `ISLET_NOTES_FILE` names another.
fn notes_file() -> Result<std::path::PathBuf, String> {
    if let Some(p) = std::env::var_os("ISLET_NOTES_FILE").filter(|p| !p.is_empty()) {
        return Ok(p.into());
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or(tr("can't find your home folder"))?;
    let docs = home.join("Documents");
    Ok(if docs.is_dir() { docs } else { home }.join(islet_core::quicknote::FILE_NAME))
}

/// Add one line to the quick-notes file.
fn add_note(text: &str) -> Result<String, String> {
    use std::io::Write;
    let line = islet_core::quicknote::entry(text, &crate::clock::now())?;
    let path = notes_file()?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| tf("can't open {}: {}", &[&path.display(), &e]))?;
    file.write_all(line.as_bytes()).map_err(|e| tf("can't write {}: {}", &[&path.display(), &e]))?;
    Ok(tf("Noted in {}.", &[&path.display()]))
}

/// Change the to-do list, save it and tell the island.
fn edit_todo(f: impl FnOnce(&mut islet_core::todo::Todo) -> Result<String, String>) -> Result<String, String> {
    let mut todo = load_todo();
    let msg = f(&mut todo)?;
    config::save_json("todo.json", &todo)?;
    prefs_changed();
    Ok(msg)
}

fn todo_text() -> String {
    let todo = load_todo();
    if todo.items.is_empty() {
        return "Nothing to do.".into();
    }
    todo.ordered()
        .iter()
        .map(|i| format!("{:>3} [{}] {}", i.id, if i.done { "x" } else { " " }, i.text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn stopwatch(cmd: &str) -> Result<String, String> {
    use islet_core::stopwatch::StopwatchCommand as S;
    let (cmd, msg) = match cmd {
        "start" => (S::Start, "Started."),
        "pause" => (S::Pause, "Paused."),
        "resume" => (S::Resume, "Resumed."),
        "lap" => (S::Lap, "Lap."),
        "reset" => (S::Reset, "Reset."),
        other => return Err(tf("unknown stopwatch command “{}” (start, pause, resume, lap or reset)", &[&other])),
    };
    control::send(&Control::Stopwatch(cmd)).map(|()| msg.into())
}

/// Add or remove a world clock.
fn world(add: bool, city: &str) -> Result<String, String> {
    use islet_core::worldclock::{find, MAX};
    let mut p = config::load_prefs();
    if add {
        let (name, _, _) =
            find(city).ok_or_else(|| tf("“{}” isn't in the list (see: islet world cities)", &[&city]))?;
        if !p.world_clocks.iter().any(|c| c.eq_ignore_ascii_case(name)) {
            if p.world_clocks.len() >= MAX {
                return Err(tf("You can show up to {} world clocks. Remove one first.", &[&MAX]));
            }
            p.world_clocks.push(name.to_string());
        }
    } else {
        p.world_clocks.retain(|c| !c.eq_ignore_ascii_case(city.trim()));
    }
    config::save_prefs(&p)?;
    prefs_changed();
    Ok(if p.world_clocks.is_empty() { "No world clocks.".into() } else { p.world_clocks.join(", ") })
}

/// One line from stdin (with a prompt when typed at a terminal).
/// The largest photo accepted (before it is shrunk).
const PHOTO_MAX: usize = 25 * 1024 * 1024;

/// Save a photo for behind Control Centre: shrunk, as a PNG in the config folder.
fn set_photo(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > PHOTO_MAX {
        return Err(tr("that photo is too big (25 MB at most)").into());
    }
    let pm = providers::art::photo_pixmap(bytes).ok_or(tr("that isn't a PNG or JPEG picture"))?;
    let png = pm.encode_png().map_err(|e| e.to_string())?;
    let dir = config::dir().ok_or(tr("no config folder"))?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(islet_core::prefs::CC_PHOTO), png).map_err(|e| e.to_string())?;
    set_look(|p| {
        p.cc_photo = true;
        Ok(tr("The photo is behind Control Centre.").into())
    })
}

/// Standard base64 (padding and whitespace allowed; a data: URL's prefix too).
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    let text = text.split_once(";base64,").map_or(text, |(_, b)| b);
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The text after a command, or stdin's for `-` (or nothing).
fn text_arg(rest: &[&str], prompt: &str) -> Result<String, String> {
    let text = match rest {
        [] | ["-"] => read_line(prompt)?,
        words => words.join(" "),
    };
    let text: String = text.trim().chars().take(islet_core::phone::MAX_TEXT).collect();
    if text.is_empty() {
        return Err(tr("Write something first.").into());
    }
    Ok(text)
}

/// Every line of stdin.
fn read_lines() -> Result<Vec<String>, String> {
    use std::io::Read;
    let mut all = String::new();
    std::io::stdin().read_to_string(&mut all).map_err(|e| e.to_string())?;
    Ok(all.lines().map(String::from).collect())
}

fn phone_replies_text() -> String {
    let p = config::load_prefs();
    if p.phone_replies.is_empty() {
        islet_core::prefs::PHONE_REPLIES.iter().map(|r| tr(r)).collect::<Vec<_>>().join("\n")
    } else {
        p.phone_replies.join("\n")
    }
}

/// The quick replies: up to four, each a few words.
fn set_phone_replies(list: &[String]) -> Result<String, String> {
    use islet_core::prefs::{MAX_REPLIES, MAX_REPLY_LEN};
    let replies: Vec<String> = list.iter().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
    if replies.len() > MAX_REPLIES || replies.iter().any(|r| r.chars().count() > MAX_REPLY_LEN) {
        return Err(tf("Up to {} quick replies, each up to {} characters.", &[&MAX_REPLIES, &MAX_REPLY_LEN]));
    }
    set_look(|p| {
        p.phone_replies = replies;
        Ok(tr("Saved.").into())
    })
}

fn read_line(prompt: &str) -> Result<String, String> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        eprintln!("{prompt}");
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(line.trim().to_string())
}

fn store_key() -> Result<String, String> {
    let key = read_line("Paste your Google Routes API key and press Enter:")?;
    let key = key.as_str();
    if key.is_empty() {
        return Err(tr("no key given").into());
    }
    secrets::set_routes_key(key)?;
    Ok(tr("Saved to the OS keychain.").into())
}

#[cfg(test)]
mod photo_tests {
    use super::base64_decode;

    #[test]
    fn base64_decodes() {
        assert_eq!(base64_decode("aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(base64_decode("data:image/png;base64,aGk=").as_deref(), Some(&b"hi"[..]));
        assert_eq!(base64_decode(" aGVs\nbG8 ").as_deref(), Some(&b"hello"[..]));
        assert!(base64_decode("not*base64").is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_trip_arguments() {
        let t = parse_trip(&["Plot", "5,", "Kampala", "Road", "--from", "Ntinda", "--label", "Work", "--mode", "boda"])
            .unwrap();
        assert_eq!(t.destination, "Plot 5, Kampala Road");
        assert_eq!((t.origin.as_str(), t.label.as_str(), t.mode), ("Ntinda", "Work", TravelMode::TwoWheeler));
        assert!(parse_trip(&["Work"]).unwrap_err().contains("--from"));
        assert!(parse_trip(&["--from", "Ntinda"]).unwrap_err().contains("where to"));
        assert!(parse_trip(&["X", "--mode", "rocket", "--from", "Y"]).is_err());
    }

    #[test]
    fn parses_alarm_arguments() {
        let a = parse_alarm(&["6:45", "am", "--label", "Gym", "--days", "weekdays"], 3).unwrap();
        assert_eq!((a.id, a.hour, a.minute, a.label.as_str(), a.days), (3, 6, 45, "Gym", alarm::WEEKDAYS));
        assert_eq!(parse_alarm(&["21:00"], 1).unwrap().days, 0, "once by default");
        assert!(parse_alarm(&["soon"], 1).is_err());
        assert!(parse_alarm(&["7:00", "--days", "funday"], 1).is_err());
    }

    #[test]
    fn parses_timer_and_focus_arguments() {
        assert_eq!(
            parse_timer(&["10m", "--label", "Tea"]).unwrap(),
            TimerCommand::Start { secs: 600.0, label: "Tea".into() }
        );
        assert!(parse_timer(&["--label", "x"]).is_err());
        assert_eq!(
            parse_focus(&["--work", "50m", "--rounds", "2"]).unwrap(),
            TimerCommand::Focus { work: 3000.0, brk: 300.0, rounds: 2 }
        );
        assert!(parse_focus(&["--rounds", "99"]).is_err());
    }

    #[test]
    fn parses_activity_arguments() {
        let c = parse_activity("build", &["--title", "Build", "--progress", "40%", "--color", "#30d158"]).unwrap();
        assert_eq!((c.title.as_str(), c.progress, c.color), ("Build", Some(0.4), Some([0x30, 0xd1, 0x58])));
        assert_eq!(parse_activity("dl", &[]).unwrap().title, "dl", "the id is the default title");
        assert!(parse_activity("x", &["--color", "red"]).is_err());
        assert!(parse_activity("--title", &[]).is_err());
    }

    #[test]
    fn island_flags_are_not_commands() {
        assert!(run(&[]).is_none());
        assert!(run(&["--mediaremote-probe".into()]).is_none());
        assert!(run(&["--help".into()]).unwrap().unwrap().contains("nav start"));
        assert!(run(&["bogus".into()]).unwrap().is_err());
        assert!(run(&["--version".into()]).unwrap().unwrap().starts_with("islet "));
    }
}
