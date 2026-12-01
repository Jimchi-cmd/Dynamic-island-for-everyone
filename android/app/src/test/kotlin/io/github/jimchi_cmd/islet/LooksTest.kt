package io.github.jimchi_cmd.islet

import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.SystemClock
import android.view.WindowManager
import islet.island.Live
import islet.island.Lyrics
import islet.island.Pop
import islet.island.Scene
import islet.island.Weather
import org.junit.Assert.assertTrue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

/** The laptop's extras on the phone, drawn: the lyrics row, the pop-ups, the looks. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w411dp-h891dp-xxhdpi")
class LooksTest {
    private val ctx = RuntimeEnvironment.getApplication()

    private fun fresh(): IslandView {
        Isle.init(ctx)
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        Isle.island.close(0)
        Isle.island.dismissPop(0)
        val v = IslandWindow(ctx, WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY).view
        Isle.onChange = { v.update() }
        return v
    }

    @Test
    fun the_bell_rewind_desk_remote_and_pick_up() {
        val v = fresh()
        val dm = ctx.resources.displayMetrics
        val dir = System.getenv("ISLET_SHOTS")
        fun shot(name: String, heightDp: Int = 380): Bitmap {
            v.update()
            v.settle()
            repeat(25) {
                org.robolectric.shadows.ShadowSystemClock.advanceBy(java.time.Duration.ofMillis(16))
                v.draw(Canvas(Bitmap.createBitmap(10, 10, Bitmap.Config.ARGB_8888)))
            }
            val bmp = Bitmap.createBitmap(dm.widthPixels, (heightDp * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            if (dir != null) {
                File(dir).mkdirs()
                File(dir, "$name.png").outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            return bmp
        }
        fun has(bmp: Bitmap, colour: Int): Boolean {
            for (y in 0 until bmp.height step 2) for (x in 0 until bmp.width step 2) if (bmp.getPixel(x, y) == colour) return true
            return false
        }
        val now = Isle.now()
        Isle.island.past.clear()
        Isle.weather = Weather(24.0, 2, true, 27.0, 18.0)
        // Control Centre with its bell (and a red dot once there's something to look back at).
        Isle.island.pop(Pop.Note("note:x", "WhatsApp", "Sam", "Lunch at one?"), now - 120_000)
        Isle.island.dismissPop(now)
        Isle.island.pop(Pop.Song("Midnight Drive", "The Example Band"), now - 60_000)
        Isle.island.dismissPop(now)
        Isle.island.longPress()
        assertTrue("a red dot on the bell", has(shot("cc-bell", 260), 0xffff453a.toInt()))
        // The bell: the last hour.
        Isle.island.showHistory()
        shot("rewind")
        assertEquals(Scene.History, Isle.island.scene(Isle.now()))
        Isle.island.close(Isle.now())
        // The desk remote, open: the computer's call with a red Mute while muted.
        Isle.island.put(
            Live.Desk("My laptop", "Midnight Drive", "The Example Band", true, "Zoom", true, "Standup", now + 300_000, "Focus", now + 1_200_000, 1_200_000, true),
            now,
        )
        Isle.island.open("desk")
        assertTrue("the red Mute button", has(shot("desk-remote", 340), 0xffff453a.toInt()))
        Isle.island.close(Isle.now())
        Isle.island.remove("desk")
        // Pick up where you left off: a notification-style pop-up with its buttons.
        Isle.island.pop(Pop.Note(Isle.PICKUP, "Your computer", "Pick up where you left off", "Focus · 13:20 · example.com/a", listOf("Start timer", "Open page")), Isle.now())
        shot("pickup", 200)
        Isle.island.dismissPop(Isle.now())
        Isle.weather = null
    }

    @Test
    fun synced_lyrics_give_the_small_music_pill_a_row() {
        val v = fresh()
        Isle.prefs.lyrics = true
        Isle.island.put(Live.Music("Song", "Band", "Player", true, 200_000, 45_000, SystemClock.elapsedRealtime()))
        Isle.lyrics = null
        v.update()
        v.settle()
        val plain = v.drawnBox()!!
        Isle.lyrics = Lyrics.parse("[00:40.00]A line\n")
        v.update()
        v.settle()
        val withRow = v.drawnBox()!!
        assertTrue("taller with lyrics: $plain → $withRow", withRow.h > plain.h + 10)
        assertTrue("…from the same top", kotlin.math.abs(withRow.y - plain.y) < 0.5)
        Isle.lyrics = null
        Isle.prefs.lyrics = false
        Isle.island.remove("music")
        Isle.onChange = null
    }

    @Test
    fun pop_ups_grown_downward_stay_by_the_camera() {
        val v = fresh()
        Isle.prefs.popsDown = true
        Isle.island.pop(Pop.Charging(64, true), Isle.now())
        v.update()
        v.settle()
        val box = v.drawnBox()!!
        assertTrue("narrow, not across the status bar: ${box.w}", box.w <= 170)
        Isle.island.dismissPop(Isle.now())
        Isle.prefs.popsDown = false
        Isle.onChange = null
    }

    @Test
    fun a_notification_grows_out_of_the_pill_with_a_small_bounce() {
        val v = fresh()
        Isle.prefs.popsDown = true
        v.update()
        v.settle()
        val idle = v.drawnBox()!!
        Isle.island.pop(Pop.Note("k", "Snapchat", "Sam", "Updating messages…", emptyList(), 1), Isle.now())
        v.update()
        val dir = System.getenv("ISLET_SHOTS")
        val dm = ctx.resources.displayMetrics
        val boxes = mutableListOf<islet.island.Box>()
        // 16 ms frames, as the screen draws them.
        for (i in 0 until 45) {
            val bmp = Bitmap.createBitmap(dm.widthPixels, (150 * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            boxes += v.drawnBox()!!
            if (dir != null && i % 3 == 0) {
                File(dir).mkdirs()
                File(dir, "note-pop-%02d.png".format(i)).outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            org.robolectric.shadows.ShadowSystemClock.advanceBy(java.time.Duration.ofMillis(16))
        }
        v.settle()
        val card = v.drawnBox()!!
        // It starts as the pill, centred on the camera…
        assertTrue("from the pill: ${boxes[0]} vs $idle", kotlin.math.abs(boxes[0].w - idle.w) < 40)
        assertTrue("…and every frame stays centred", boxes.all { kotlin.math.abs(it.centerX - idle.centerX) < 0.5 })
        // …goes a little past its size and comes back (the bounce)…
        val tallest = boxes.maxOf { it.h }
        assertTrue("a bounce: $tallest vs ${card.h}", tallest > card.h + 1 && tallest < card.h * 1.12)
        assertTrue("never wider than the screen", boxes.all { it.x >= 0 && it.right <= dm.widthPixels / dm.density })
        // …and ends up against the camera's pill.
        assertTrue("up against the pill: ${card.y} vs ${idle.bottom}", card.y < idle.bottom)
        // Going, it is pulled back up into the pill.
        Isle.island.dismissPop(Isle.now())
        v.update()
        val going = mutableListOf<islet.island.Box>()
        for (i in 0 until 45) {
            val bmp = Bitmap.createBitmap(dm.widthPixels, (150 * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            going += v.drawnBox()!!
            if (dir != null && i % 3 == 0) {
                File(dir, "note-close-%02d.png".format(i)).outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            org.robolectric.shadows.ShadowSystemClock.advanceBy(java.time.Duration.ofMillis(16))
        }
        // (The empty island's width follows its clock's text, so compare with where it ends.)
        v.settle()
        val home = v.drawnBox()!!
        assertTrue("shrinks from the card", going[0].h > home.h + 20)
        assertTrue("…into the pill: ${going.last()} vs $home", kotlin.math.abs(going.last().w - home.w) < 1 && kotlin.math.abs(going.last().h - home.h) < 1)
        assertTrue("…squeezed at most a little", going.all { it.h >= home.h * 0.94 && it.w >= home.w * 0.94 })
        assertTrue("…gently (still moving after 100 ms)", going[6].h > home.h + 4)
        assertTrue("…centred all the way", going.all { kotlin.math.abs(it.centerX - home.centerX) < 0.5 })
        Isle.prefs.popsDown = false
        Isle.onChange = null
    }

    @Test
    fun flashlight_hotspot_and_power_saving() {
        val v = fresh()
        val dm = ctx.resources.displayMetrics
        val dir = System.getenv("ISLET_SHOTS")
        val yellow = 0xffffd60a.toInt()
        val green = 0xff32d74b.toInt()
        fun shot(name: String, heightDp: Int = 110): Bitmap {
            v.update()
            v.settle()
            repeat(25) {
                org.robolectric.shadows.ShadowSystemClock.advanceBy(java.time.Duration.ofMillis(16))
                v.draw(Canvas(Bitmap.createBitmap(10, 10, Bitmap.Config.ARGB_8888)))
            }
            val bmp = Bitmap.createBitmap(dm.widthPixels, (heightDp * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            if (dir != null) {
                File(dir).mkdirs()
                File(dir, "$name.png").outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            return bmp
        }
        fun has(bmp: Bitmap, colour: Int): Boolean {
            for (y in 0 until bmp.height step 2) for (x in 0 until bmp.width step 2) if (bmp.getPixel(x, y) == colour) return true
            return false
        }
        val p = Isle.prefs
        p.popsDown = true
        p.idleShows = "both"
        Isle.battery = 64
        // Power saving: the battery turns yellow.
        Isle.powerSave = true
        assertTrue("a yellow battery", has(shot("saver-idle"), yellow))
        Isle.powerSave = false
        assertFalse("green again", has(shot("battery-idle"), yellow))
        // The hotspot: waves beside the camera.
        Isle.hotspot = true
        assertTrue("hotspot waves", has(shot("hotspot-idle"), green))
        Isle.hotspot = false
        // Their pop-ups.
        Isle.island.pop(Pop.Hotspot(true), Isle.now())
        assertTrue(has(shot("hotspot-pop", 130), green))
        Isle.island.dismissPop(Isle.now())
        Isle.island.pop(Pop.PowerSaver(true), Isle.now())
        assertTrue(has(shot("saver-pop", 130), yellow))
        Isle.island.dismissPop(Isle.now())
        // A new song: its cover, its name, and back / pause / skip.
        Isle.island.put(Live.Music("Midnight Drive", "The Example Band", "Player", true, 215_000, 46_000, SystemClock.elapsedRealtime()))
        Isle.island.pop(Pop.Song("Midnight Drive", "The Example Band"), Isle.now())
        shot("song-pop", 130)
        assertTrue("three buttons", v.hitRects().size >= 3)
        Isle.island.dismissPop(Isle.now())
        Isle.island.remove("music")
        // The flashlight: on the island while it's on, with a big switch and its strength when opened.
        Isle.torchOn = true
        Isle.torchLevel = 3
        Isle.torchMax = 5
        Isle.syncTorch()
        assertTrue("the flashlight on the island", has(shot("flashlight-small"), yellow))
        Isle.island.open("flashlight")
        val card = shot("flashlight-card", 330)
        // How much light is in the card (its red, summed over a grid; the background is dark).
        fun light(b: Bitmap): Long {
            var sum = 0L
            for (y in 0 until b.height step 3) for (x in 0 until b.width step 3) {
                val px = b.getPixel(x, y)
                if ((px shr 16 and 0xff) > 80) sum += (px shr 16 and 0xff)
            }
            return sum
        }
        val bright = light(card)
        assertTrue("its switch and strength take taps", v.hitRects().isNotEmpty() && v.sliderRects().isNotEmpty())
        val narrow = v.drawnBox()!!
        assertTrue("a tall, narrow card: $narrow", narrow.h > narrow.w && narrow.w < 220)
        // Weaker: a narrower beam.
        Isle.torchLevel = 1
        Isle.syncTorch()
        val weak = shot("flashlight-card-weak", 330)
        val dim = light(weak)
        assertTrue("weaker, less light: $dim vs $bright", dim < bright)
        // Off: the torch grey, no beam.
        Isle.torchOn = false
        val off = light(shot("flashlight-card-off", 330))
        assertTrue("off, hardly any: $off vs $dim", off < dim)
        Isle.torchOn = true
        Isle.island.close(Isle.now())
        // Switched off in settings, or put out: gone.
        p.flashlightLive = false
        Isle.syncTorch()
        assertTrue(Isle.island.all.none { it is Live.Flashlight })
        p.flashlightLive = true
        Isle.torchOn = false
        Isle.syncTorch()
        assertTrue(Isle.island.all.none { it is Live.Flashlight })
        p.popsDown = false
        Isle.onChange = null
    }

    @Test
    fun pop_ups_both_ways() {
        // Set ISLET_SHOTS to a folder to save each pop-up sideways and grown downward.
        val dir = System.getenv("ISLET_SHOTS") ?: return
        val v = fresh()
        val dm = ctx.resources.displayMetrics
        File(dir).mkdirs()
        fun shot(name: String, heightDp: Int = 130) {
            v.update()
            v.settle()
            val bmp = Bitmap.createBitmap(dm.widthPixels, (heightDp * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            File(dir, "$name.png").outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        val pops = listOf(
            "charging" to Pop.Charging(64, true),
            "silent" to Pop.Ringer(Pop.RingerMode.Silent),
            "wifi" to Pop.Wifi("Home"),
            "volume" to Pop.Level(Pop.LevelKind.Volume, 0.6f),
            "note" to Pop.Note("k", "Chat", "Sam", "Are you coming tonight?"),
        )
        for (down in listOf(false, true)) {
            Isle.prefs.popsDown = down
            for ((name, pop) in pops) {
                Isle.island.pop(pop, Isle.now())
                shot("pop-${if (down) "down" else "side"}-$name")
                while (Isle.island.scene(Isle.now()) is Scene.Popped) Isle.island.dismissPop(Isle.now())
            }
        }
        Isle.prefs.popsDown = false
        Isle.onChange = null
    }

    @Test
    fun pictures_clear_of_the_status_bar() {
        // Set ISLET_SHOTS to a folder to save the small island growing downward.
        val dir = System.getenv("ISLET_SHOTS") ?: return
        val v = fresh()
        val dm = ctx.resources.displayMetrics
        File(dir).mkdirs()
        fun shot(name: String) {
            v.update()
            v.settle()
            repeat(30) {
                org.robolectric.shadows.ShadowSystemClock.advanceBy(java.time.Duration.ofMillis(16))
                v.draw(Canvas(Bitmap.createBitmap(10, 10, Bitmap.Config.ARGB_8888)))
            }
            val bmp = Bitmap.createBitmap(dm.widthPixels, (110 * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            File(dir, "$name.png").outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        val p = Isle.prefs
        p.popsDown = true
        p.idleClock = true
        shot("down-idle")
        p.clockFace = "seconds"
        shot("down-idle-seconds")
        p.clockFace = "day"
        shot("down-idle-day")
        p.clockFace = "time"
        Isle.charging = true
        shot("down-idle-charging")
        Isle.charging = false
        p.idleShows = "split"
        shot("down-idle-split")
        p.idleShows = "none"
        shot("down-idle-none")
        p.idleShows = "both"
        p.lyrics = true
        Isle.artColor = 0xffe24070.toInt()
        Isle.island.put(Live.Music("Midnight Drive", "The Example Band", "Player", true, 215_000, 46_000, SystemClock.elapsedRealtime()))
        Isle.lyrics = Lyrics.parse("[00:40.00]Headlights on the empty road\n")
        shot("down-music-lyrics")
        Isle.lyrics = null
        p.lyrics = false
        shot("down-music")
        Isle.island.put(Live.Timer("Focus", Isle.now() + 600_000, 1_500_000, null, false))
        shot("down-two")
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        Isle.island.put(Live.Call("note:c", "Sam", "Phone", false, Isle.now() - 65_000))
        shot("down-call")
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        Isle.island.put(Live.Progress("note:d", "file.zip", "Files", 40))
        shot("down-download")
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        // Control Centre whole at the Small size (it used to lose its last row).
        p.size = islet.island.IslandSize.Small
        Isle.island.longPress()
        v.update()
        v.settle()
        val tall = Bitmap.createBitmap(dm.widthPixels, (300 * dm.density).toInt(), Bitmap.Config.ARGB_8888)
        tall.eraseColor(0xff2b2b33.toInt())
        v.draw(Canvas(tall))
        File(dir, "small-control-centre.png").outputStream().use { tall.compress(Bitmap.CompressFormat.PNG, 100, it) }
        Isle.island.close(0)
        p.size = islet.island.IslandSize.Medium
        Isle.onChange = null
    }

    @Test
    fun the_empty_island_shows_the_time_and_battery_the_time_split_or_nothing() {
        // Someone who had the old switch off gets "nothing"; on, "time and battery".
        val store = ctx.getSharedPreferences("island", android.content.Context.MODE_PRIVATE)
        store.edit().remove("idle_shows").putBoolean("idle_clock", false).commit()
        assertEquals("none", Prefs(ctx).idleShows)
        assertFalse(Prefs(ctx).idleClock)
        store.edit().remove("idle_shows").putBoolean("idle_clock", true).commit()
        assertEquals("both", Prefs(ctx).idleShows)
        val v = fresh()
        val p = Isle.prefs
        p.idleShows = "split"
        assertTrue(p.idleClock)
        v.update()
        v.settle()
        // Split: as wide as two digits each side, narrower than time and battery.
        val split = v.drawnBox()!!.w
        p.idleShows = "both"
        v.update()
        v.settle()
        val both = v.drawnBox()!!.w
        p.idleShows = "none"
        v.update()
        v.settle()
        val none = v.drawnBox()!!.w
        assertTrue("split $split < both $both", split < both)
        assertTrue("nothing $none <= split $split", none <= split)
        p.idleShows = "both"
        Isle.onChange = null
    }

    @Test
    fun pictures() {
        // Set ISLET_SHOTS to a folder to save how each looks.
        val dir = System.getenv("ISLET_SHOTS") ?: return
        val v = fresh()
        val dm = ctx.resources.displayMetrics
        File(dir).mkdirs()
        fun shot(name: String, heightDp: Int = 110) {
            v.update()
            v.settle()
            // Let anything that slides in (the lyrics line) arrive.
            repeat(30) {
                org.robolectric.shadows.ShadowSystemClock.advanceBy(java.time.Duration.ofMillis(16))
                v.draw(Canvas(Bitmap.createBitmap(10, 10, Bitmap.Config.ARGB_8888)))
            }
            val bmp = Bitmap.createBitmap(dm.widthPixels, (heightDp * dm.density).toInt(), Bitmap.Config.ARGB_8888)
            bmp.eraseColor(0xff2b2b33.toInt())
            v.draw(Canvas(bmp))
            File(dir, "$name.png").outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        val p = Isle.prefs
        p.popsDown = false
        p.idleClock = true
        Isle.battery = 82
        // The small music pill with its lyrics row.
        p.lyrics = true
        Isle.artColor = 0xffe24070.toInt()
        Isle.island.put(Live.Music("Midnight Drive", "The Example Band", "Player", true, 215_000, 46_000, SystemClock.elapsedRealtime()))
        Isle.lyrics = Lyrics.parse("[00:40.00]Headlights on the empty road\n")
        shot("lyrics-pill")
        // Two things at once: the pill, the liquid neck, the bubble.
        Isle.lyrics = null
        p.lyrics = false
        Isle.island.put(Live.Timer("Focus", Isle.now() + 600_000, 1_500_000, null, false))
        shot("neck")
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        // Pop-ups: volume, a device's battery, fully charged.
        Isle.island.pop(Pop.Level(Pop.LevelKind.Volume, 0.6f), Isle.now())
        shot("pop-volume")
        Isle.island.dismissPop(Isle.now())
        Isle.island.pop(Pop.Bluetooth("Galaxy Buds", true, 74), Isle.now())
        shot("pop-buds")
        Isle.island.dismissPop(Isle.now())
        Isle.island.pop(Pop.Charging(100, true), Isle.now())
        shot("pop-full")
        while (Isle.island.scene(Isle.now()) is Scene.Popped) Isle.island.dismissPop(Isle.now())
        // The strip with the weather.
        Isle.weather = Weather(24.0, 1, true, 27.0, 18.0)
        Isle.island.tap(Isle.now())
        shot("strip")
        Isle.island.close(Isle.now())
        Isle.island.dismissPop(0)
        // Looks: tinted, blue accent, notch, the day on the clock.
        p.style = "tinted"
        p.accent = "blue"
        p.notch = true
        p.clockFace = "day"
        shot("look-tinted-notch")
        p.style = "black"
        p.accent = "purple"
        p.notch = false
        p.clockFace = "seconds"
        shot("look-seconds")
        p.clockFace = "time"
        // An open timer card with its Control Centre button.
        Isle.island.put(Live.Timer("Focus", Isle.now() + 600_000, 1_500_000, null, false))
        Isle.island.open(Isle.island.all.first().id)
        shot("card-timer", 260)
        Isle.island.close(0)
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        // The control centre, opened from the music card, as on the computer.
        Isle.weather = Weather(24.0, 2, true, 24.0, 16.0)
        Isle.wifiOn = true
        Isle.wifiName = "Turi Wi-Fi"
        Isle.btOn = false
        Isle.island.put(Live.Music("Song", "Band", "Player", true, 200_000, 0, SystemClock.elapsedRealtime()))
        Isle.island.open("music")
        Isle.island.showControls()
        shot("control-centre-laptop-style", 240)
        Isle.island.showToggles()
        shot("toggles", 320)
        Isle.island.close(0)
        Isle.island.all.forEach { Isle.island.remove(it.id) }
        Isle.weather = null
        Isle.onChange = null
    }
}
