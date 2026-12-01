# Islet on your Android phone

The Islet app for Android does two things, and you can use either or both:

1. **An island on the phone itself:** a black pill round the front camera that grows to show what is going on, like the one on your computer. See [The island on your phone](#the-island-on-your-phone).
2. **Your phone on your computer's island:** the phone's notifications, what is playing (with working play, next and previous buttons), its maps app's directions and its battery level show on the computer. See [Pair](#pair).

Everything is free. The app is open source, in the [`android`](../android) folder.

iPhones can't do this: iOS doesn't let an app read other apps' notifications or draw over them.

## The island on your phone

### Set it up

Install the app first (see [Install the app](#install-the-app)); Android 8 or later. Then open Islet. Under **The island on this phone**:

1. **Notification access** → **Allow**, then turn on Islet. The island needs it for notifications, music, calls, directions and downloads.
2. **Round the camera (recommended)** → **Open Accessibility** → **Islet island** → turn it on. This lets the island sit over the status bar, round the front camera, and gives the control centre its screenshot and lock buttons. Islet asks for no accessibility events and reads nothing on your screen.
   - **Or**, if you'd rather not use accessibility: **Display over other apps** → **Allow**. The island then shows just below the status bar.

If **Set up** says the switch is "stopped by your phone", it's on but Android isn't running it: turn **Islet island** off and on again, and set Islet's battery use to **Unrestricted** (Settings → Apps → Islet → Battery) so the phone doesn't stop it again. Without it running, the lock and screenshot buttons can't work and the status bar takes taps on the top of the island.

On Android 13 and later, a switch may be greyed out because the app wasn't installed from a store. Open the phone's **Settings → Apps → Islet**, tap **⋮** at the top right, choose **Allow restricted settings**, and try again.

Optional permissions, each asked for with its own button:

- **Calendar:** count down to meetings, with a **Join** button for Google Meet, Zoom, Teams, Webex, Whereby and Jitsi links.
- **Photos:** show each new screenshot.
- **Nearby devices:** name the Bluetooth device that connected.
- **Location:** Android shares the Wi-Fi network's name only with apps allowed location. Islet reads no location.
- **Modify system settings:** the brightness slider.
- **Microphone** (only if you switch on **Bars follow the sound**): Android lets an app read the loudness of what's playing only with this permission. Islet doesn't use the microphone and records nothing; it reads four levels while music plays.

### Use it

- **Tap the empty island** for a strip, as the computer's island shows when hovered: the battery and the weather on the left of the camera, the time and memory use (or download speed, under Look) on the right. **Tap the strip** for the card: the time and date, Wi-Fi and Bluetooth (blue while on, with the network's and device's names), and round buttons for the quick launcher, notes, the speed test, the control centre, the calendar, a screenshot and lock. The calendar button shows the month; under it, your next class, what's left of today's agenda (or the next meeting), a deadline and the alarm, then 1, 5, 10 and 25-minute timer buttons, focus rounds, alarms and the stopwatch.
- **Tap** something going on (music, a call) to open it. Swipe up, tap anywhere else, or press back to close it; tapping the open card itself leaves it open.
- **Long-press** for the control centre.
- **Swipe sideways** when two things are going on (a call and music, say) to switch which one leads. The second one sits in a small bubble beside the island; tap the bubble to open it.
- Tap a notification pop-up to open it, or a screenshot pop-up to see the picture.

### What it shows

| | On the island | Opened |
|---|---|---|
| **Music** (any player; paused music leaves after 15 seconds) | The cover and moving bars, with a border in the cover's colour; with lyrics on, the line being sung slides along a row under the camera | Cover, title, artist, a progress bar you can drag, previous / play / next, the sleep timer (moon) and the lyrics button. Tap the cover to open the player. |
| **Calls** | A green phone and the call's length | The caller, with the phone app's own buttons (answer, decline, hang up, mute, speaker) |
| **Directions** (Google Maps, Waze, Organic Maps, OsmAnd, HERE, Sygic, Yandex) | The turn arrow and the distance | The next turn and the road |
| **Timers** | Time left | Pause, add a minute, stop. Focus rounds go focus → break, with a longer break after every fourth. A buzz and a sound when it ends. |
| **Stopwatch** | Time so far | Laps, pause, reset |
| **Another app's countdown** (the Clock app's timer) | Time left | Open the app |
| **Meetings** (from 15 minutes before to 5 after) | Minutes to go | Join, or open the calendar |
| **Downloads and uploads** | A ring filling up | The file, the app and the percentage |
| **Lessons** (your class timetable, from 15 minutes before) | Minutes to go, then the time left | The lesson, its room and times, and how far through it you are |
| **Nothing going on** | The time left of the camera and the battery right of it, with a soft glowing rim; a plane, hotspot waves or a moon in airplane mode, with the hotspot on or in Do Not Disturb; a yellow battery while power saving is on | The strip, then the card (see above) |

Notification pop-ups show the sender's picture (or their initial), how many messages the app has sent lately, and the notification's own buttons, such as **Reply** and **Mark as read**. **Reply** opens a small box to type into, and the answer goes back through the app as it would from the notification. Payments from Google Wallet, Samsung Wallet, PayPal, Revolut and Wise show as **Paid** with the amount.

Pop-ups, each with its own switch: new notifications (for 3 seconds by default; **How long notifications show** makes it 2 or 5), charging, fully charged and low battery (20, 10 and 5 %), ring / vibrate / silent, airplane mode, the hotspot, power saving, Do Not Disturb, Wi-Fi and Bluetooth connecting (with earbuds' and headphones' battery when they report it), volume and brightness (off until you switch it on; Android's own slider still shows too, and brightness shows only when set by hand), new screenshots, and timers ending. Every open card has a **‹ Control Centre** button at its top. Notifications don't pop up during Do Not Disturb, and **Apps that never pop up** keeps chosen apps quiet.

**Grow downward** (Pop-ups, off at first): if the pop-ups spread over your status bar's clock and battery (on many Samsung phones they do), switch this on. Charging, silent mode, Wi-Fi, volume and the rest then drop down from the camera in a narrow pill, with their words under the camera, and notifications open just below the status bar instead of over it.

### Control centre

Long-press the island, or tap **‹ Control Centre** on any open card. It looks like the computer's: the time and date, the weather with today's high and low, Wi-Fi and Bluetooth (blue while on, with the network's name), round buttons for to-do, the speed test and the toggles, and a second row with search, the calendar, a screenshot and lock. Opened from a card, a **Now Playing ›** button (or Timer ›, Directions › and so on) at the top goes back to it.

**Look → Control Centre** gives it one of four layouts, as on the computer: **Classic** (above), **Modules** (Wi-Fi, Bluetooth, speed and the toggles in a block of round buttons, a big search button beside it and the rest under it), **Sliders** (volume and brightness as two tall sliders you drag up and down, beside a grid of the buttons) and **Dock** (a big clock over a wash of the accent colour, with every button in one labelled row). **Background photo** puts one of your photos behind it, darkened so the buttons stay readable; Islet keeps a shrunken copy in its own files on the phone, and **Remove** deletes it. **Button order** sets the order the buttons appear in, in every layout (↑ and ↓; **Usual order** puts them back).

While the flashlight is on it shows on the island (**Flashlight on the island**, in Look); tap it for a big switch to put it out and, on Android 13 and later where the phone allows it, a slider for how bright it is.

The **toggles** button opens flashlight, Do Not Disturb, ring or vibrate, airplane mode, volume, brightness, and up to four shortcut apps; **‹ Back** returns to the control centre. Android doesn't let apps switch Wi-Fi, Bluetooth or airplane mode, so those buttons open the phone's own panel.

### Looks

Black, **Tinted** (a dark shade of the accent colour, or of a **Tint colour** of your own: pick one of eleven or type #rrggbb) or frosted **Glass**; an **accent colour** for the rim (purple, blue, pink, green, orange or white); the clock on the empty island as 14:05, Wed 14:05 or 14:05:09; a **Notch shape** with square top corners joined to the top of the screen; when two things are going on, a liquid neck joins the pill and its bubble; (Android doesn't let the island blur what's behind it); a glowing rim; size (small, medium, large); nudges left, right, up, down and wider for phones where the pill doesn't sit exactly on the camera; font (Inter, as on the computer, by default; or the phone's own, light, condensed, serif, mono); the empty pill on or off; a border in the album's colour while music plays; the moving bars; °C or °F; the plane and moon; green and orange dots while the camera or microphone is on; and hiding the island in landscape (videos and games).

### Weather, clocks, to-do and notes

- **Weather:** choose a place and the clock card shows the temperature, the sky, and today's high and low. It comes from Open-Meteo, free and without an account; Islet sends it only your place's coordinates, at most every half hour.
- **World clocks:** up to three cities.
- **To-do:** add, tick and delete. The first unfinished one shows on the clock card.
- **Quick notes:** one line at a time, with the date and time. **Share all** sends them to any app.

### Classes, deadlines, alarms and focus

- **Class timetable:** enter your week once (Classes & deadlines → Add a lesson). The island counts down from 15 minutes before each lesson and then shows the time left in it; the calendar card says "Maths in 25 min" or "Free 45 min · then Physics". **Do Not Disturb during lessons** turns it on when a lesson starts and off when it ends, if Islet turned it on.
- **Deadlines:** calendar events in the next two weeks called exam, test, quiz, essay, assignment, homework, coursework, project, report, presentation, submission, due or hand in show on the calendar card with a countdown ("in 3 days"). They need calendar access.
- **Alarms:** set one from the Alarms page (or the bell on the calendar card), at a time or in 20 minutes or an hour. It goes into the phone's own Clock app, so it rings even if Islet is closed.
- **Focus streak:** each day you finish at least one focus round adds to the streak; it shows on the island's timer ("4 days in a row") and in Timer & focus.
- **Language:** Look → Language picks one of ten languages (English, Spanish, French, German, Portuguese, Russian, Chinese, Japanese, Arabic, Hindi), or Automatic to follow the phone. The island, pop-ups and this app all change.
- **The music card:** tap the island while something plays. It shows a big cover (tap it, or the player's name at the top right, to open the player), the song, a progress bar in the cover's colour to drag, previous and next either side of a big white play/pause button, the sleep timer (moon) and lyrics buttons at the ends, and a volume slider. With lyrics on, the line being sung and the next one sit at the bottom; with them off, the card is shorter. **‹ Control Centre** at its top opens the control centre, whose **‹ Back** button brings you back.
- **Sleep timer:** the moon on the music card (or the Music page) pauses the music after 15, 30, 45 or 60 minutes.

### Also in the app

- **Quick launcher:** the search button on the island's card opens a search box; type a few letters of an app or one of your own links (websites, `tel:` numbers, `mailto:` addresses or an app's own links, added under Quick launcher) and tap it, or press Enter for the first.
- **Battery:** charge, how it's charging, health, temperature, voltage, type, roughly what a full charge holds today, and on Android 14 and later the number of charge cycles. Android doesn't tell apps how much a battery has worn. Under it, memory and storage in use.
- **Activities from other apps** (What it shows, off until you switch it on): automation apps such as Tasker put a title and a progress ring on the island, as `islet activity` does on the computer. Send the broadcast `io.github.jimchi_cmd.islet.ACTIVITY` with the extras `command` (`start`, `update` or `end`), `id` (letters, digits, `.`, `-`, `_`), `title` and `progress` (0–100; leave it out for a spinner). Up to three at once.
- **Speed test:** about 35 MB with Cloudflare's public speed-test servers, only when you press the button. Above it, the phone's network use right now, every second; nothing goes online for that.
- **Bars follow the sound** (Music): the bars beside a song move with the music rather than on their own. Off until you switch it on; some phones don't allow it, and then the bars move on their own as before.

### What the laptop island does that the phone can't

Android doesn't let apps do these, so they stay on the computer:

- **Clipboard history:** since Android 10 only the keyboard and the app in front may read the clipboard.
- **Per-app volume** and the **app switcher:** Android has no way for an app to set other apps' volume or list their windows.
- **System monitor** and the **performance alert** (CPU use per app): Android 8 and later hide other apps' use. The strip shows the phone's memory use instead.
- **Plugins** (scripts on the island) and the **file shelf**: Android apps can't run your scripts or hold files for dragging into other apps.
- **Switching Wi-Fi, Bluetooth and airplane mode:** the buttons open the phone's own panel instead.
- **Replacing the volume slider:** Android's own one still shows when you press the volume buttons.

### Privacy

The island runs on the phone. It goes online only for what you switch on: weather for the place you chose, lyrics (LRCLIB gets the song's title, artist and length), and the speed test. Notifications, music and everything else never leave the phone unless you pair it with your computer, and then only over your own Wi-Fi, encrypted.

## Your phone on your computer's island

### What you need

- Islet 0.3.3 or later on the computer (0.3.0 to 0.3.2 needed Islet Pro for this).
- A phone with Android 8 or later.
- Both on the same Wi-Fi (or other local network).

### Install the app

The app isn't on the Play Store. You install the APK file yourself:

1. On the phone, open Islet's [releases page](https://github.com/Jimchi-cmd/Dynamic-island-for-everyone/releases) and download the `.apk` file.
2. Open the downloaded file. Android asks whether your browser may install apps: allow it, then tap **Install**.

Builds made before a release are on the repository's **Actions** tab: open the latest **Android** run and download `islet-android-debug`. You need to be signed in to GitHub to download these.

### Pair

1. On the computer: Islet Settings → **Wi-Fi, Bluetooth & phone** → **Your Android phone** → **Pair a phone**. A QR code appears.
2. On the phone: open Islet and tap **Scan the code**. Allow the camera, and point it at the code.
3. The app asks for **notification access**. Tap **Open settings** and turn on Islet.

On Android 13 and later the switch may be greyed out, because the app was not installed from a store:

1. Open the phone's Settings → Apps → Islet.
2. Tap the three dots at the top right and choose **Allow restricted settings**.
3. Go back to the Islet app and tap **Allow notification access** again.

The app then shows **Connected to** and your computer's name, and the island shows the phone's battery.

If the computer's firewall asks whether Islet may accept connections, allow it on **private** networks.

### Check that it works

- Play a song on the phone: it appears on the island. The island's play, next and previous buttons control the phone.
- Send yourself a message: it pops up on the island.
- Start directions in Google Maps or Waze: the next turn shows on the computer's island too.
- Have someone call you: the computer's island opens with their name and **Answer** and **Decline**.
- Plug the phone in: the island shows it charging.

### Phone and computer together

- **Answer messages from the computer:** when a message that can be answered (WhatsApp, Messages and other chat apps with a reply button) arrives, the computer's island shows quick replies under it: tap one and it goes out from the phone. Choose your own four in Islet Settings → **Phone and computer together**, or type a reply there (or `islet phone reply "See you at 5"`).
- **Calls on the computer:** when the phone rings, the computer's island opens with who is calling and **Answer** and **Decline**; they press the phone's own buttons, so you then talk on the phone (or the headset connected to it). Once answered, the island shows how long the call has lasted, with **Hang up**. The buttons are there when the call's notification has them (the phone app on Android 12 and later; WhatsApp and others where they offer them); otherwise the island just says who it is.
- **Rewind:** the bell at the top right of Control Centre (on the phone and the computer) shows what the island showed in the last hour: messages, songs, calls, directions, photos. Tap one to open it again (or, on the computer, to reply, copy or open it). It is kept in memory only.
- **Your own reply:** under a phone message on the computer's island, **Type…** opens a box addressed to that message.
- **Clear on the phone too:** **Clear** on the computer's notifications card clears the phone's newest notification there as well.
- **Photos and screenshots** (switch on in the phone app → Your computer): each new screenshot or camera photo goes to the computer, made smaller (at most 2048 pixels), saved in Downloads → "From your phone" and put on the island's shelf to drag into a chat or document. Images you saved from elsewhere are not sent.
- **Desk remote:** while the phone is charging and connected, its island shows the computer's call (with a big **Mute**), its music, its timer and its next event. Tap the island for the card.
- **Pick up where you left off:** step away from the computer for three minutes and the phone offers, when you next unlock it, what the computer was doing (start its timer here, open the page you copied last, play the song). Put the phone down and, back at the computer, the island offers what the phone was doing. Only how long you've been away is read, every 20 seconds while a phone is connected; never what you type.
- **Find your phone:** **Ring my phone** in Settings, in the island's right-click menu, or `islet phone ring`. The phone rings loudly at alarm volume, even on silent, until you tap **Stop**, open Islet, or a minute passes.
- **Send to the phone:** type or paste in Settings → **Send to your phone** (or `islet phone send <text>`). It lands on the phone's clipboard, with a notification; a link opens with one tap.
- **Send to the computer:** on the phone, **Share → Send to computer** (Islet) puts text or a link on the computer's clipboard, and the island says so.

For the Stop and Open buttons, allow Islet's notifications on the phone (Your computer → **Allow notifications**, on Android 13 and later).

### If it doesn't connect

- **"Looking for…" doesn't change:** check that both devices are on the same Wi-Fi, that Islet is running on the computer, and that the firewall allows it. Guest and public Wi-Fi often stop devices from reaching each other.
- **The computer got a new address:** pair again. The code holds the computer's address at the time.
- **It worked, then stopped overnight:** some phones stop background apps to save battery. In the phone's Settings → Apps → Islet → Battery, choose **Unrestricted**.
- **After installing a newer build, Android says the app can't be installed:** builds made before a signing key was set up are each signed differently. Uninstall the old one first, then install and pair again.

## What is sent, and how it is protected

- The phone sends notifications' app name, title and text, the playing song's title, artist and position, the words of a maps app's turn-by-turn notification, who is calling (and whether the call can be answered from the computer), and the battery level. Other ongoing notifications (music players, downloads), ones marked secret, and group summaries are not sent. When switched on, new screenshots and camera photos are sent too. On putting the phone down, its timer and the song playing are sent (for Pick up). The app has a switch each for notifications, music, directions, calls, photos, the desk remote and Pick up.
- The phone and the computer talk directly over your network. Nothing goes through the internet, and there is no account or server.
- Pairing: the computer makes a random 256-bit key and shows it in the QR code with its address. The key is kept in the computer's keychain and in the phone app's private storage, and nowhere else. Treat the QR code like a password.
- Each connection derives its own key from the pairing key and fresh random numbers from both sides (HMAC-SHA-256). Every message is sealed with AES-256-GCM and carries a counter that only goes up, so a recorded message can't be replayed.
- A device without the key is disconnected before anything it sends is used.
- **New code** in Settings makes a fresh key (the old code stops working), and **Unpair** removes it.

From a terminal:

```bash
islet phone pair
```

```bash
islet phone status
```

```bash
islet phone unpair
```

## For the maintainer: a signing key for releases

Without a signing key, each build is signed with a throwaway debug key, so a new build can't be installed over an old one (Android says "App not installed": uninstall Islet first, then install the new one). `scripts/setup-signing.sh` (or `setup-signing.ps1` on Windows) does the steps below in one go ([docs/signing.md](signing.md)). The first signed release still needs that one reinstall over a debug-signed one; every release after it installs over the last. To sign releases with one key by hand:

1. Make a keystore once, on your own computer, and keep it and its passwords safe (losing it means users must reinstall):

```bash
keytool -genkeypair -v -keystore islet-release.jks -keyalg RSA -keysize 4096 -validity 10000 -alias islet
```

2. Add four repository **secrets** (Settings → Secrets and variables → Actions):
   - `ANDROID_KEYSTORE_BASE64`: the keystore file, base64-encoded;
   - `ANDROID_KEYSTORE_PASSWORD`;
   - `ANDROID_KEY_ALIAS` (`islet` above);
   - `ANDROID_KEY_PASSWORD`.

The release workflow then builds a signed release APK. Never commit the keystore.
