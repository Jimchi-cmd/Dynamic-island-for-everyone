package islet.protocol

// The messages are small, flat JSON objects. Written and read by hand, so
// this module needs no library and runs the same on Android and in tests.

/** A JSON string, quoted and escaped. */
fun jsonString(s: String): String {
    val out = StringBuilder(s.length + 2).append('"')
    for (c in s) {
        when {
            c == '"' -> out.append("\\\"")
            c == '\\' -> out.append("\\\\")
            c == '\n' -> out.append("\\n")
            c == '\r' -> out.append("\\r")
            c == '\t' -> out.append("\\t")
            c.code < 0x20 -> out.append(String.format("\\u%04x", c.code))
            else -> out.append(c)
        }
    }
    return out.append('"').toString()
}

/** What the phone tells the computer. */
object FromPhone {
    fun hello(name: String) = """{"t":"hello","name":${jsonString(name)}}"""

    fun battery(level: Int, charging: Boolean) = """{"t":"battery","level":${level.coerceIn(0, 100)},"charging":$charging}"""

    /** `id` names it for a reply; `reply`: the computer may answer it. */
    fun note(app: String, title: String, text: String, id: String = "", reply: Boolean = false) =
        """{"t":"note","app":${jsonString(app)},"title":${jsonString(title)},"text":${jsonString(text)},""" +
            """"id":${jsonString(id)},"reply":$reply}"""

    /** Text or a link from the phone's Share menu, for the computer's clipboard. */
    fun share(text: String) = """{"t":"share","text":${jsonString(text.take(MAX_TEXT))}}"""

    /** `title` empty: nothing is playing. Times in seconds (0: unknown). */
    fun media(title: String, artist: String, app: String, playing: Boolean, duration: Double, position: Double) =
        """{"t":"media","title":${jsonString(title)},"artist":${jsonString(artist)},"app":${jsonString(app)},""" +
            """"playing":$playing,"duration":${number(duration)},"position":${number(position)}}"""

    /**
     * Turn-by-turn directions from a maps app, as its notification words
     * them: `title` the next step ("250 m"), `text` the rest. Both empty:
     * they ended.
     */
    fun nav(app: String, title: String, text: String) =
        """{"t":"nav","app":${jsonString(app)},"title":${jsonString(title)},"text":${jsonString(text)}}"""

    /**
     * A phone call: `state` "ringing", "ongoing" or "ended"; `secs`, how long
     * an answered call has lasted; and which buttons its notification has.
     */
    fun call(
        name: String,
        app: String,
        state: String,
        secs: Double = 0.0,
        answer: Boolean = false,
        decline: Boolean = false,
        hangUp: Boolean = false,
    ) = """{"t":"call","name":${jsonString(name)},"app":${jsonString(app)},"state":${jsonString(state)},""" +
        """"secs":${number(secs)},"answer":$answer,"decline":$decline,"hang_up":$hangUp}"""

    /** One part of a photo (`data`: base64 of at most PHOTO_PART bytes), numbered from 0. */
    fun photo(id: String, name: String, screenshot: Boolean, part: Int, parts: Int, data: String) =
        """{"t":"photo","id":${jsonString(id)},"name":${jsonString(name)},"screenshot":$screenshot,""" +
            """"part":$part,"parts":$parts,"data":${jsonString(data)}}"""

    /** A button on the desk remote: "mute", "play_pause", "next", "previous" or "timer". */
    fun remote(action: String) = """{"t":"remote","do":${jsonString(action)}}"""

    /** What the computer could pick up (sent when the phone is put down). */
    fun handoff(h: Handoff) =
        """{"t":"handoff","timer":${jsonString(h.timer)},"timer_left":${number(h.timerLeft)},"timer_running":${h.timerRunning},""" +
            """"song":${jsonString(h.song)},"artist":${jsonString(h.artist)},"link":${jsonString(h.link)},"note":${jsonString(h.note)}}"""

    const val PING = """{"t":"ping"}"""

    private fun number(v: Double) = if (v.isFinite() && v > 0) String.format(java.util.Locale.ROOT, "%.3f", v) else "0"
}

/** The largest piece of a photo in one message (bytes, before base64). */
const val PHOTO_PART = 32 * 1024

/** Something to carry on with on the other device; every field may be empty. */
data class Handoff(
    val timer: String = "",
    val timerLeft: Double = 0.0,
    val timerRunning: Boolean = false,
    val song: String = "",
    val artist: String = "",
    val link: String = "",
    val note: String = "",
) {
    val isEmpty get() = timer.isEmpty() && song.isEmpty() && link.isEmpty() && note.isEmpty()

    companion object {
        fun from(f: Map<String, String>) = Handoff(
            timer = f["timer"].orEmpty(),
            timerLeft = f["timer_left"]?.toDoubleOrNull() ?: 0.0,
            timerRunning = f["timer_running"] == "true",
            song = f["song"].orEmpty(),
            artist = f["artist"].orEmpty(),
            link = f["link"].orEmpty().takeIf { it.startsWith("https://") && it.none { c -> c.isWhitespace() } }.orEmpty(),
            note = f["note"].orEmpty().take(MAX_TEXT),
        )
    }
}

/** What the phone's desk remote shows about the computer; every field may be empty. */
data class Desk(
    val music: String = "",
    val artist: String = "",
    val playing: Boolean = false,
    val call: String = "",
    val muted: Boolean = false,
    val next: String = "",
    val nextIn: Double = 0.0,
    val timer: String = "",
    val timerLeft: Double = 0.0,
    val timerRunning: Boolean = false,
) {
    val isEmpty get() = music.isEmpty() && call.isEmpty() && next.isEmpty() && timer.isEmpty()
}

/** What the computer may ask of a call. */
val CALL_ACTIONS = setOf("answer", "decline", "hang_up")

/** The longest text sent either way (characters). */
const val MAX_TEXT = 4000

/** What the computer tells the phone. */
sealed class ToPhone {
    data class Ok(val name: String) : ToPhone()

    /** "play_pause", "next" or "previous". */
    data class Command(val action: String) : ToPhone()

    object Pong : ToPhone()

    /** Answer the notification `id` (from `FromPhone.note`). */
    data class Reply(val id: String, val text: String) : ToPhone()

    /** Ring loudly until found. */
    object Ring : ToPhone()

    /** Text or a link for the phone's clipboard. */
    data class Send(val text: String) : ToPhone()

    /** Press a button on the phone's call: "answer", "decline" or "hang_up". */
    data class Call(val action: String) : ToPhone()

    /** Clear the phone's notification `id` (from `FromPhone.note`). */
    data class Dismiss(val id: String) : ToPhone()

    /** What the desk remote shows. */
    data class DeskState(val desk: Desk) : ToPhone()

    /** What could be picked up on the phone, sent when the computer is left. */
    data class HandoffOffer(val handoff: Handoff) : ToPhone()

    companion object {
        /** Null for anything this version doesn't know. */
        fun parse(json: String): ToPhone? {
            val fields = flatObject(json) ?: return null
            return when (fields["t"]) {
                "ok" -> Ok(fields["name"] ?: "")
                "command" -> fields["do"]?.let { Command(it) }
                "pong" -> Pong
                "reply" -> Reply(fields["id"] ?: return null, (fields["text"] ?: return null).take(MAX_TEXT))
                "ring" -> Ring
                "send" -> Send((fields["text"] ?: return null).take(MAX_TEXT))
                "call" -> fields["do"]?.takeIf { it in CALL_ACTIONS }?.let { Call(it) }
                "dismiss" -> fields["id"]?.takeIf { it.isNotEmpty() && it.length <= 64 }?.let { Dismiss(it) }
                "desk" -> DeskState(
                    Desk(
                        music = fields["music"].orEmpty(),
                        artist = fields["artist"].orEmpty(),
                        playing = fields["playing"] == "true",
                        call = fields["call"].orEmpty(),
                        muted = fields["muted"] == "true",
                        next = fields["next"].orEmpty(),
                        nextIn = fields["next_in"]?.toDoubleOrNull() ?: 0.0,
                        timer = fields["timer"].orEmpty(),
                        timerLeft = fields["timer_left"]?.toDoubleOrNull() ?: 0.0,
                        timerRunning = fields["timer_running"] == "true",
                    ),
                )
                "handoff" -> HandoffOffer(Handoff.from(fields))
                else -> null
            }
        }
    }
}

/** The fields of a flat JSON object: strings, and numbers, true and false as their text (null and nesting are refused or skipped). */
fun flatObject(json: String): Map<String, String>? {
    val s = json.trim()
    if (s.length < 2 || s.first() != '{' || s.last() != '}') return null
    val out = HashMap<String, String>()
    var i = 1
    fun skipSpace() {
        while (i < s.length && s[i].isWhitespace()) i++
    }
    fun string(): String? {
        if (i >= s.length || s[i] != '"') return null
        i++
        val b = StringBuilder()
        while (i < s.length && s[i] != '"') {
            var c = s[i++]
            if (c == '\\') {
                if (i >= s.length) return null
                c = when (val e = s[i++]) {
                    'n' -> '\n'
                    'r' -> '\r'
                    't' -> '\t'
                    'b' -> '\b'
                    'f' -> '\u000c'
                    'u' -> {
                        if (i + 4 > s.length) return null
                        val code = s.substring(i, i + 4).toIntOrNull(16) ?: return null
                        i += 4
                        code.toChar()
                    }
                    else -> e
                }
            }
            b.append(c)
        }
        if (i >= s.length) return null
        i++
        return b.toString()
    }
    while (true) {
        skipSpace()
        if (i >= s.length) return null
        if (s[i] == '}') return out
        val key = string() ?: return null
        skipSpace()
        if (i >= s.length || s[i] != ':') return null
        i++
        skipSpace()
        if (i < s.length && s[i] == '"') {
            out[key] = string() ?: return null
        } else {
            // A number, true, false or null: kept as its text (null left out).
            val start = i
            while (i < s.length && s[i] != ',' && s[i] != '}') i++
            val raw = s.substring(start, i).trim()
            if (raw.isEmpty() || raw.any { it == '{' || it == '[' }) return null
            if (raw != "null") out[key] = raw
        }
        skipSpace()
        if (i < s.length && s[i] == ',') i++
    }
}
