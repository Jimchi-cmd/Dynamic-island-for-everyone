package islet.island

/**
 * What the island showed in the last hour (messages, songs, payments,
 * screenshots, calls, directions), newest first, so a pop-up that came
 * and went can be found again from Control Centre's bell. Kept in memory
 * only: never written to storage.
 */
class History {
    enum class Kind { Message, Song, Payment, Screenshot, Call, Directions }

    /** `key`: the island's id for it (a notification's "note:…" key), to open it again. */
    data class Entry(val at: Long, val kind: Kind, val title: String, val detail: String, val key: String)

    private val entries = ArrayDeque<Entry>()

    fun add(kind: Kind, title: String, detail: String, key: String, now: Long) {
        val t = title.trim()
        if (t.isEmpty()) return
        forgetOld(now)
        if (entries.take(3).any { it.kind == kind && it.title == t && it.detail == detail.trim() }) return
        entries.addFirst(Entry(now, kind, t, detail.trim(), key))
        while (entries.size > MAX) entries.removeLast()
    }

    /** What the island showed, as it shows: remembered where it's worth finding again. */
    fun saw(p: Pop, now: Long) {
        when (p) {
            is Pop.Note -> add(Kind.Message, p.title.ifEmpty { p.app }, p.text.lineSequence().firstOrNull().orEmpty(), p.key, now)
            is Pop.Song -> add(Kind.Song, p.title, p.artist, "song", now)
            is Pop.Payment -> add(Kind.Payment, p.amount, p.merchant, "", now)
            is Pop.Screenshot -> add(Kind.Screenshot, "Screenshot", "", p.uri, now)
            else -> {}
        }
    }

    fun saw(live: Live, now: Long) {
        when (live) {
            is Live.Call -> if (live.incoming) add(Kind.Call, live.name, live.app, live.id, now)
            is Live.Navigation -> add(Kind.Directions, live.title, live.text, live.id, now)
            else -> {}
        }
    }

    fun forgetOld(now: Long) {
        while (entries.isNotEmpty() && now - entries.last().at > KEEP_MS) entries.removeLast()
    }

    /** The last hour, newest first. */
    fun recent(now: Long): List<Entry> {
        forgetOld(now)
        return entries.toList()
    }

    fun clear() = entries.clear()

    companion object {
        const val KEEP_MS = 60 * 60_000L
        const val MAX = 40

        /** "now", "4 min", "1 h". */
        fun ago(ms: Long): String {
            val m = ms.coerceAtLeast(0) / 60_000
            return when {
                m == 0L -> "now"
                m < 60 -> "$m min"
                else -> "${m / 60} h"
            }
        }
    }
}
