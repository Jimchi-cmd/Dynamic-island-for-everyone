//! The phone companion's link: an Android phone on the same
//! network sends its notifications, music and battery level to the island.
//!
//! Pairing: the computer makes a random 256-bit key and shows it in a QR
//! code, with its address. The phone scans it. Nothing else ever carries
//! the key, and it never leaves the two devices.
//!
//! Each connection: the computer sends 16 random bytes, the phone answers
//! with 16 of its own, and both derive a session key from the pairing key
//! and the two (HMAC-SHA-256). Every message after that is AES-256-GCM
//! under the session key, with a counter that only goes up: a recorded
//! message can't be replayed, in this connection or a later one.
//!
//! The Android app implements the same thing in Kotlin; both sides test
//! against the vectors in this file's tests.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What the computer says first, before its 16 random bytes.
pub const GREETING: &[u8; 6] = b"ISLET1";
pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 16;
/// The largest message, sealed. Anything longer ends the connection.
pub const MAX_FRAME: usize = 64 * 1024;
const LABEL: &[u8] = b"islet-phone-v1";

/// HMAC-SHA-256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(data).finalize();
    Sha256::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize().into()
}

/// The key for one connection, from the pairing key and both sides' random bytes.
pub fn session_key(pairing_key: &[u8; KEY_LEN], server: &[u8; NONCE_LEN], client: &[u8; NONCE_LEN]) -> [u8; 32] {
    let mut data = Vec::with_capacity(LABEL.len() + 2 * NONCE_LEN);
    data.extend_from_slice(LABEL);
    data.extend_from_slice(server);
    data.extend_from_slice(client);
    hmac_sha256(pairing_key, &data)
}

/// Which side is sealing: the two never share a nonce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Computer = 1,
    Phone = 2,
}

/// One end of a connection, once both sides have the session key.
pub struct Channel {
    cipher: Aes256Gcm,
    side: Side,
    sent: u64,
    received: u64,
}

impl Channel {
    pub fn new(session_key: &[u8; 32], side: Side) -> Self {
        Self { cipher: Aes256Gcm::new(session_key.into()), side, sent: 0, received: 0 }
    }

    fn nonce(side: Side, counter: u64) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[0] = side as u8;
        n[4..].copy_from_slice(&counter.to_be_bytes());
        n
    }

    /// Seal a message: its counter (8 bytes), then the ciphertext and tag.
    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        self.sent += 1;
        let nonce = Self::nonce(self.side, self.sent);
        let sealed = self.cipher.encrypt(&Nonce::from(nonce), plain).unwrap_or_default();
        let mut out = Vec::with_capacity(8 + sealed.len());
        out.extend_from_slice(&self.sent.to_be_bytes());
        out.extend_from_slice(&sealed);
        out
    }

    /// Open the other side's message. Fails on a wrong key, a changed
    /// byte, or a counter that doesn't move forward (a replay).
    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, &'static str> {
        let (counter, sealed) = frame.split_first_chunk::<8>().ok_or("too short")?;
        let counter = u64::from_be_bytes(*counter);
        if counter <= self.received {
            return Err("an old message, sent again");
        }
        let from = if self.side == Side::Computer { Side::Phone } else { Side::Computer };
        let nonce = Self::nonce(from, counter);
        let plain = self.cipher.decrypt(&Nonce::from(nonce), sealed).map_err(|_| "not sealed with our key")?;
        self.received = counter;
        Ok(plain)
    }
}

/// What the phone tells the computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromPhone {
    /// First message of a connection.
    Hello {
        name: String,
    },
    Battery {
        level: u8,
        charging: bool,
    },
    /// A notification on the phone. `id` names it for a reply; `reply`:
    /// it can be answered (a messaging app's reply button).
    Note {
        app: String,
        title: String,
        text: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        reply: bool,
    },
    /// Text or a link shared to the computer from the phone's Share menu.
    Share {
        text: String,
    },
    /// What is playing on the phone (`title` empty: nothing).
    Media {
        #[serde(default)]
        title: String,
        #[serde(default)]
        artist: String,
        #[serde(default)]
        app: String,
        #[serde(default)]
        playing: bool,
        /// Seconds; 0 when the player doesn't say.
        #[serde(default)]
        duration: f64,
        #[serde(default)]
        position: f64,
    },
    /// Turn-by-turn directions from the phone's maps app, as its
    /// notification words them: `title` is the next step ("250 m"),
    /// `text` the rest ("Turn left onto Main St"). Both empty: they ended.
    Nav {
        #[serde(default)]
        app: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        text: String,
    },
    /// A phone call: `state` is "ringing", "ongoing" or "ended"; `secs`, how
    /// long an ongoing call has lasted; `answer`, `decline` and `hang_up`,
    /// which buttons the phone's call notification has (so the computer
    /// can press them).
    Call {
        #[serde(default)]
        name: String,
        #[serde(default)]
        app: String,
        #[serde(default)]
        state: String,
        #[serde(default)]
        secs: f64,
        #[serde(default)]
        answer: bool,
        #[serde(default)]
        decline: bool,
        #[serde(default)]
        hang_up: bool,
    },
    /// A new photo or screenshot, in parts of at most `PHOTO_PART` bytes
    /// (base64 in `data`), numbered from 0. Sent only when the user turned
    /// it on in the phone app.
    Photo {
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        screenshot: bool,
        part: u32,
        parts: u32,
        data: String,
    },
    /// A button on the phone's desk remote: "mute", "play_pause", "next",
    /// "previous" or "timer" (pause or go on).
    Remote {
        r#do: String,
    },
    /// What could be picked up on the computer, sent when the phone is put
    /// down: its timer, the song, the page it shared last. Empty: nothing.
    Handoff(Handoff),
    Ping,
}

/// What can be picked up on the other device ("pick up where you left off").
/// Every field may be empty.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Handoff {
    /// The running timer's name, how many seconds it has left, and whether it runs.
    pub timer: String,
    pub timer_left: f64,
    pub timer_running: bool,
    /// The song playing (or paused), and its artist.
    pub song: String,
    pub artist: String,
    /// A web page (https only).
    pub link: String,
    /// The note being written.
    pub note: String,
}

impl Handoff {
    pub fn is_empty(&self) -> bool {
        self.timer.is_empty() && self.song.is_empty() && self.link.is_empty() && self.note.is_empty()
    }
}

/// What the computer shows on the phone's desk remote. Every field may be empty.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Desk {
    /// The song on the computer and its artist, and whether it plays.
    pub music: String,
    pub artist: String,
    pub playing: bool,
    /// The app with a call on the computer (the microphone in use), and whether it's muted.
    pub call: String,
    pub muted: bool,
    /// The next calendar event and the seconds until it starts.
    pub next: String,
    pub next_in: f64,
    /// The computer's timer: its name, seconds left, and whether it runs.
    pub timer: String,
    pub timer_left: f64,
    pub timer_running: bool,
}

/// The largest piece of a photo in one message (bytes, before base64).
pub const PHOTO_PART: usize = 32 * 1024;
/// The largest photo the computer takes (bytes).
pub const PHOTO_MAX: usize = 12 * 1024 * 1024;

/// Puts photos back together from their parts. One photo at a time is
/// kept; a new id starts over. Anything out of order, too big or not a
/// JPEG / PNG / WebP is dropped.
#[derive(Debug, Default)]
pub struct PhotoParts {
    id: String,
    parts: Vec<Option<Vec<u8>>>,
    bytes: usize,
}

/// A photo that arrived whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Photo {
    pub name: String,
    pub screenshot: bool,
    pub data: Vec<u8>,
}

impl PhotoParts {
    /// Add one part; the whole photo once its last part is in.
    pub fn add(&mut self, id: &str, name: &str, screenshot: bool, part: u32, parts: u32, data: &str) -> Option<Photo> {
        let (part, parts) = (part as usize, parts as usize);
        if parts == 0 || part >= parts || parts > PHOTO_MAX.div_ceil(PHOTO_PART) {
            return None;
        }
        if self.id != id || self.parts.len() != parts {
            *self = Self { id: id.to_string(), parts: vec![None; parts], bytes: 0 };
        }
        let bytes = base64url_decode(data).or_else(|| base64_decode(data))?;
        if bytes.len() > PHOTO_PART || self.bytes + bytes.len() > PHOTO_MAX {
            *self = Self::default();
            return None;
        }
        self.bytes += bytes.len();
        self.parts[part] = Some(bytes);
        if self.parts.iter().any(Option::is_none) {
            return None;
        }
        let data: Vec<u8> = std::mem::take(&mut self.parts).into_iter().flatten().flatten().collect();
        *self = Self::default();
        let ext = image_kind(&data)?;
        Some(Photo { name: photo_name(name, ext), screenshot, data })
    }
}

/// "jpg", "png" or "webp" from a file's first bytes.
pub fn image_kind(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// A safe file name: letters, digits, spaces, dots, dashes and underscores,
/// with the extension its bytes call for.
pub fn photo_name(name: &str, ext: &str) -> String {
    // Never a folder: only what follows the last slash.
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let stem: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || " ._-".contains(*c))
        .take(80)
        .collect::<String>()
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    let stem = if stem.is_empty() { "Photo".to_string() } else { stem };
    format!("{stem}.{ext}")
}

/// Standard base64 (with + and /, padding allowed), for the Android app's encoder.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mapped: String = text
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    base64url_decode(&mapped)
}

/// What the computer tells the phone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToPhone {
    /// The hello was read: the keys match.
    Ok {
        name: String,
    },
    /// A button on the island's music card: "play_pause", "next" or "previous".
    Command {
        r#do: String,
    },
    Pong,
    /// Answer a notification (`id` from its `Note`).
    Reply {
        id: String,
        text: String,
    },
    /// Ring loudly until it is found (or a minute has passed).
    Ring,
    /// Text or a link for the phone's clipboard.
    Send {
        text: String,
    },
    /// Press a button on the phone's call: "answer", "decline" or "hang_up".
    Call {
        r#do: String,
    },
    /// Clear the phone's notification `id` (from its `Note`).
    Dismiss {
        id: String,
    },
    /// What the phone's desk remote shows.
    Desk(Desk),
    /// What could be picked up on the phone, sent when the computer is left.
    Handoff(Handoff),
}

/// The paired phone's id among the battery devices.
pub const PHONE_DEVICE: &str = "islet-phone";

/// The longest text sent either way (characters).
pub const MAX_TEXT: usize = 4000;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64 for links (RFC 4648 §5), without padding.
pub fn base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = B64.iter().position(|b| *b == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// What the QR code says: where the computer is, and the pairing key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    /// The computer's addresses on the local network (the phone tries each).
    pub hosts: Vec<String>,
    pub port: u16,
    pub key: [u8; KEY_LEN],
    pub name: String,
}

impl Pairing {
    /// `islet://pair?h=192.168.1.20,10.0.0.5&p=47821&k=…&n=My%20laptop`
    pub fn to_uri(&self) -> String {
        let name: String = self
            .name
            .bytes()
            .map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect();
        format!("islet://pair?h={}&p={}&k={}&n={name}", self.hosts.join(","), self.port, base64url(&self.key))
    }

    pub fn from_uri(uri: &str) -> Option<Self> {
        let query = uri.trim().strip_prefix("islet://pair?")?;
        let (mut hosts, mut port, mut key, mut name) = (Vec::new(), None, None, String::new());
        for part in query.split('&') {
            let (k, v) = part.split_once('=')?;
            match k {
                "h" => hosts = v.split(',').filter(|h| !h.is_empty()).map(String::from).collect(),
                "p" => port = v.parse::<u16>().ok(),
                "k" => key = base64url_decode(v).and_then(|b| <[u8; KEY_LEN]>::try_from(b).ok()),
                "n" => name = percent_decode(v),
                _ => {}
            }
        }
        let ok = !hosts.is_empty()
            && hosts.iter().all(|h| h.chars().all(|c| c.is_ascii_alphanumeric() || ".:-".contains(c)));
        if !ok {
            return None;
        }
        Some(Self { hosts, port: port?, key: key?, name })
    }
}

fn percent_decode(v: &str) -> String {
    let b = v.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| v.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    // The same values are in the Android app's ProtocolTest.kt.
    const KEY: [u8; 32] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29,
        30, 31,
    ];
    const SERVER: [u8; 16] = [0xA0; 16];
    const CLIENT: [u8; 16] = [0xB1; 16];

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test case 2: key "Jefe", data "what do ya want for nothing?".
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: a key longer than the block is hashed first.
        assert_eq!(
            hex(&hmac_sha256(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First")),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn both_ends_agree_and_replays_are_refused() {
        let key = session_key(&KEY, &SERVER, &CLIENT);
        let (mut computer, mut phone) = (Channel::new(&key, Side::Computer), Channel::new(&key, Side::Phone));
        let hello = serde_json::to_vec(&FromPhone::Hello { name: "Pixel".into() }).unwrap();
        let frame = phone.seal(&hello);
        assert_eq!(computer.open(&frame).unwrap(), hello);
        // The same frame again, or an older one later, is refused.
        assert!(computer.open(&frame).is_err());
        let second = phone.seal(b"two");
        let third = phone.seal(b"three");
        assert_eq!(computer.open(&third).unwrap(), b"three");
        assert!(computer.open(&second).is_err(), "it arrived after a newer one");
        // A changed byte, or a frame bounced back to its sender, fails.
        let mut bent = phone.seal(b"four");
        *bent.last_mut().unwrap() ^= 1;
        assert!(computer.open(&bent).is_err());
        let own = computer.seal(b"hi phone");
        assert!(computer.open(&own).is_err(), "its own message isn't the phone's");
        assert_eq!(phone.open(&own).unwrap(), b"hi phone");
        // Another connection has another key.
        let other = session_key(&KEY, &[0xA1; 16], &CLIENT);
        assert!(Channel::new(&other, Side::Computer).open(&Channel::new(&key, Side::Phone).seal(b"x")).is_err());
    }

    #[test]
    fn test_vectors_for_the_android_app() {
        let key = session_key(&KEY, &SERVER, &CLIENT);
        assert_eq!(hex(&key), VECTOR_SESSION_KEY);
        let frame = Channel::new(&key, Side::Phone).seal(br#"{"t":"ping"}"#);
        assert_eq!(hex(&frame), VECTOR_FRAME);
    }
    const VECTOR_SESSION_KEY: &str = "2d4df88021832e07dedd23b231d0d9a846c014f644903c5bcfe8f959fa71f65e";
    const VECTOR_FRAME: &str = "0000000000000001b158e8ab0848a57bcbb1eb1276826dc2777d0e8c47f8ea6d07569641";

    #[test]
    fn messages_are_small_json() {
        let m: FromPhone = serde_json::from_str(r#"{"t":"battery","level":82,"charging":true}"#).unwrap();
        assert_eq!(m, FromPhone::Battery { level: 82, charging: true });
        let m: FromPhone =
            serde_json::from_str(r#"{"t":"media","title":"Song","artist":"Band","playing":true}"#).unwrap();
        assert!(
            matches!(m, FromPhone::Media { ref title, playing: true, duration, .. } if title == "Song" && duration == 0.0)
        );
        assert_eq!(serde_json::from_str::<FromPhone>(r#"{"t":"ping"}"#).unwrap(), FromPhone::Ping);
        assert_eq!(
            serde_json::from_str::<FromPhone>(r#"{"t":"nav","app":"Maps","title":"250 m","text":"Turn left"}"#)
                .unwrap(),
            FromPhone::Nav { app: "Maps".into(), title: "250 m".into(), text: "Turn left".into() }
        );
        assert!(
            serde_json::from_str::<FromPhone>(r#"{"t":"shell","cmd":"rm"}"#).is_err(),
            "nothing else is understood"
        );
        let m: FromPhone = serde_json::from_str(
            r#"{"t":"call","name":"Amina","app":"Phone","state":"ringing","answer":true,"decline":true}"#,
        )
        .unwrap();
        assert!(
            matches!(m, FromPhone::Call { ref name, answer: true, decline: true, hang_up: false, .. } if name == "Amina")
        );
        assert_eq!(
            serde_json::to_string(&ToPhone::Call { r#do: "answer".into() }).unwrap(),
            r#"{"t":"call","do":"answer"}"#
        );
        assert_eq!(
            serde_json::to_string(&ToPhone::Command { r#do: "next".into() }).unwrap(),
            r#"{"t":"command","do":"next"}"#
        );
    }

    #[test]
    fn the_newer_messages_are_flat_json() {
        // The phone's parser reads flat objects only: no nesting either way.
        let desk = ToPhone::Desk(Desk { music: "Song".into(), playing: true, next_in: 300.0, ..Desk::default() });
        let json = serde_json::to_string(&desk).unwrap();
        assert!(json.starts_with(r#"{"t":"desk","music":"Song","#) && json.matches('{').count() == 1, "{json}");
        let h = ToPhone::Handoff(Handoff { link: "https://example.com".into(), ..Handoff::default() });
        assert_eq!(serde_json::to_string(&h).unwrap().matches('{').count(), 1);
        assert_eq!(
            serde_json::to_string(&ToPhone::Dismiss { id: "n4".into() }).unwrap(),
            r#"{"t":"dismiss","id":"n4"}"#
        );
        let m: FromPhone = serde_json::from_str(r#"{"t":"handoff","song":"Song","timer_left":90}"#).unwrap();
        assert!(matches!(m, FromPhone::Handoff(ref h) if h.song == "Song" && h.timer_left == 90.0 && !h.is_empty()));
        let m: FromPhone = serde_json::from_str(r#"{"t":"remote","do":"mute"}"#).unwrap();
        assert_eq!(m, FromPhone::Remote { r#do: "mute".into() });
        let m: FromPhone = serde_json::from_str(
            r#"{"t":"photo","id":"p1","name":"Shot.png","screenshot":true,"part":0,"parts":2,"data":"AAA"}"#,
        )
        .unwrap();
        assert!(matches!(m, FromPhone::Photo { parts: 2, screenshot: true, .. }));
        assert!(Handoff::default().is_empty());
    }

    #[test]
    fn photos_come_back_together_from_their_parts() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend((0..70_000u32).map(|i| (i % 251) as u8));
        let chunks: Vec<String> = png.chunks(PHOTO_PART).map(base64url).collect();
        let mut p = PhotoParts::default();
        let n = chunks.len() as u32;
        // Out of order is fine; the whole photo comes with its last part.
        assert_eq!(p.add("a", "Screenshot_1.png", true, 2, n, &chunks[2]), None);
        assert_eq!(p.add("a", "Screenshot_1.png", true, 0, n, &chunks[0]), None);
        let photo = p.add("a", "Screenshot_1.png", true, 1, n, &chunks[1]).expect("complete");
        assert_eq!((photo.name.as_str(), photo.screenshot, photo.data.len()), ("Screenshot_1.png", true, png.len()));
        assert_eq!(photo.data, png);
        // Not a picture, a part too big, or a path in the name: refused or cleaned.
        assert_eq!(p.add("b", "x.png", false, 0, 1, &base64url(b"hello")), None);
        assert_eq!(p.add("c", "x", false, 0, 1, &base64url(&vec![0u8; PHOTO_PART + 1])), None);
        assert_eq!(p.add("d", "x", false, 0, 100_000, "AA"), None);
        assert_eq!(photo_name("../../etc/passwd", "jpg"), "passwd.jpg");
        assert_eq!(photo_name("C:\\Windows\\evil.exe", "png"), "evil.png");
        assert_eq!(photo_name("", "png"), "Photo.png");
        assert_eq!(base64_decode("aGk+Pz8/").unwrap(), b"hi>???");
    }

    #[test]
    fn the_pairing_link_round_trips() {
        let p = Pairing {
            hosts: vec!["192.168.1.20".into(), "10.0.0.5".into()],
            port: 47821,
            key: KEY,
            name: "Joram's laptop".into(),
        };
        let uri = p.to_uri();
        assert_eq!(
            uri,
            "islet://pair?h=192.168.1.20,10.0.0.5&p=47821&k=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8&n=Joram%27s%20laptop"
        );
        assert_eq!(Pairing::from_uri(&uri), Some(p));
        assert_eq!(Pairing::from_uri("https://example.com"), None);
        assert_eq!(Pairing::from_uri("islet://pair?h=a&p=1&k=short"), None);
        assert_eq!(
            Pairing::from_uri("islet://pair?h=bad host&p=1&k=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"),
            None
        );
        assert_eq!(base64url_decode(&base64url(b"any bytes at all!")).unwrap(), b"any bytes at all!");
    }
}
