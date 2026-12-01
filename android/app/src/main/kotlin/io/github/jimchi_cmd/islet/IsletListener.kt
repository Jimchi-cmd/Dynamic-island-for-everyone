package io.github.jimchi_cmd.islet

import android.app.Notification
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.net.ConnectivityManager
import android.net.Network
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.MediaStore
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import androidx.core.content.ContextCompat
import islet.island.NoteKind
import islet.island.Notes
import islet.protocol.FromPhone
import islet.protocol.Link
import islet.protocol.LinkListener
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * The part that runs in the background. Android starts it once the user
 * allows notification access, and keeps it running; it holds the link to
 * the computer and sends it three things: new notifications, what is
 * playing, and the battery level. It also presses play, next and previous
 * when the island's buttons ask.
 */
class IsletListener : NotificationListenerService(), LinkListener {
    private var link: Link? = null
    private var sender: ExecutorService? = null
    private val main = Handler(Looper.getMainLooper())
    private var controller: MediaController? = null
    private var lastMedia = ""
    private var lastBattery = ""

    /** The call notification being sent, its buttons, and what was last sent. */
    private var callKey: String? = null
    private var callButtons = CallButtons(null, null, null)
    private var lastCall = ""

    /** The maps app's notification being sent as directions, and what was last sent. */
    private var navKey: String? = null
    private var lastNav = ""
    private var watching = false

    /** Reply buttons of recent notifications, by the id the computer knows them by. */
    private val replies = object : LinkedHashMap<String, Notification.Action>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Notification.Action>?) = size > 30
    }
    private var nextReply = 0

    /** Each sent notification's key, by the id the computer knows it by (to clear it from there). */
    private val noteKeys = object : LinkedHashMap<String, String>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, String>?) = size > 60
    }

    /** The last text sent for each notification, so an update that changes nothing isn't sent again. */
    private val sentNotes = object : LinkedHashMap<String, String>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, String>?) = size > 60
    }

    private val mediaCallback = object : MediaController.Callback() {
        override fun onPlaybackStateChanged(state: PlaybackState?) {
            Isle.media(controller)
            sendMedia()
        }

        override fun onMetadataChanged(metadata: MediaMetadata?) {
            Isle.media(controller)
            sendMedia()
        }

        override fun onSessionDestroyed() = pickSession()
    }

    private val sessionsChanged = MediaSessionManager.OnActiveSessionsChangedListener { pickSession() }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent != null) sendBattery(intent)
        }
    }

    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            link?.retryNow()
        }
    }

    override fun onListenerConnected() {
        instance = this
        sender = Executors.newSingleThreadExecutor()
        Isle.init(this)
        watch()
        reload()
        // What is already showing, without popping each one up again.
        try {
            activeNotifications?.forEach { Isle.posted(it, quiet = true) }
        } catch (e: SecurityException) {
            // Access withdrawn meanwhile.
        }
        IslandHost.listenerUp(this)
    }

    override fun onListenerDisconnected() {
        teardown()
    }

    override fun onDestroy() {
        teardown()
        super.onDestroy()
    }

    /** (Re)start the link with the pairing as it now stands. */
    fun reload() {
        link?.stop()
        link = null
        Hub.computer = null
        Hub.problem = ""
        val pairing = Store.pairing(this)
        if (pairing != null) {
            link = Link(pairing, phoneName(), this).also { it.start() }
        }
        Hub.changed()
    }

    private fun watch() {
        if (watching) return
        watching = true
        ContextCompat.registerReceiver(
            this,
            batteryReceiver,
            IntentFilter(Intent.ACTION_BATTERY_CHANGED),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        try {
            getSystemService(MediaSessionManager::class.java)
                ?.addOnActiveSessionsChangedListener(sessionsChanged, ComponentName(this, IsletListener::class.java))
        } catch (e: SecurityException) {
            // Notification access was just withdrawn.
        }
        try {
            getSystemService(ConnectivityManager::class.java)?.registerDefaultNetworkCallback(networkCallback)
        } catch (e: RuntimeException) {
            // Too many callbacks registered on this device: the link retries on its own timer.
        }
        ContextCompat.registerReceiver(
            this,
            screen,
            IntentFilter().apply {
                addAction(Intent.ACTION_SCREEN_OFF)
                addAction(Intent.ACTION_USER_PRESENT)
            },
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        pickSession()
    }

    private fun teardown() {
        if (instance === this) instance = null
        IslandHost.listenerDown()
        link?.stop()
        link = null
        Hub.computer = null
        Hub.changed()
        if (watching) {
            watching = false
            try {
                unregisterReceiver(batteryReceiver)
                unregisterReceiver(screen)
            } catch (e: IllegalArgumentException) {
                // Wasn't registered.
            }
            watchPhotos(false)
            getSystemService(MediaSessionManager::class.java)?.removeOnActiveSessionsChangedListener(sessionsChanged)
            try {
                getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(networkCallback)
            } catch (e: RuntimeException) {
                // Wasn't registered.
            }
        }
        controller?.unregisterCallback(mediaCallback)
        controller = null
        sender?.shutdownNow()
        sender = null
    }

    /** Send off the main thread: the network isn't allowed on it. */
    private fun post(json: String) {
        val current = link ?: return
        try {
            sender?.execute { current.send(json) }
        } catch (e: java.util.concurrent.RejectedExecutionException) {
            // Shutting down.
        }
    }

    private fun phoneName(): String {
        val model = Build.MODEL ?: "Phone"
        val maker = Build.MANUFACTURER ?: ""
        return if (maker.isEmpty() || model.startsWith(maker, ignoreCase = true)) model else "$maker $model"
    }

    private fun appName(packageName: String?): String {
        if (packageName.isNullOrEmpty()) return ""
        return try {
            packageManager.getApplicationLabel(packageManager.getApplicationInfo(packageName, 0)).toString()
        } catch (e: Exception) {
            packageName.substringAfterLast('.').replaceFirstChar { it.uppercase() }
        }
    }

    // ---- The link's events ------------------------------------------------

    override fun onConnected(computer: String) {
        Hub.computer = computer
        Hub.problem = ""
        Hub.changed()
        main.post {
            // Tell the computer where things stand.
            lastBattery = ""
            lastMedia = ""
            lastNav = ""
            resendNav()
            lastCall = ""
            resendCall()
            watchPhotos(true)
            Isle.syncDesk()
            registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))?.let { sendBattery(it) }
            sendMedia()
        }
    }

    override fun onDisconnected(reason: String) {
        main.post {
            watchPhotos(false)
            Isle.syncDesk()
        }
        Hub.computer = null
        Hub.problem = reason
        Hub.changed()
    }

    override fun onCommand(action: String) {
        main.post {
            val c = controller ?: return@post
            val controls = c.transportControls
            when (action) {
                "play_pause" -> if (c.playbackState?.state == PlaybackState.STATE_PLAYING) controls.pause() else controls.play()
                "next" -> controls.skipToNext()
                "previous" -> controls.skipToPrevious()
            }
        }
    }

    // ---- Notifications ----------------------------------------------------

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        if (sbn != null) Isle.removed(sbn)
        if (sbn != null && sbn.key == navKey) endNav()
        if (sbn != null && sbn.key == callKey) endCall()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        if (sbn != null) Isle.posted(sbn)
        if (sbn != null) directions(sbn)
        if (sbn != null) call(sbn)
        if (sbn == null || !Store.sendNotes(this)) return
        // Not our own, not the lasting ones (music players, downloads,
        // "app is running"), and not ones marked secret.
        if (sbn.packageName == packageName || sbn.isOngoing) return
        val n = sbn.notification ?: return
        if (n.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        if (n.visibility == Notification.VISIBILITY_SECRET) return
        when (n.category) {
            Notification.CATEGORY_TRANSPORT, Notification.CATEGORY_SERVICE, Notification.CATEGORY_PROGRESS -> return
        }
        val extras = n.extras ?: return
        val title = extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
        val text = (extras.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: extras.getCharSequence(Notification.EXTRA_TEXT))
            ?.toString()?.trim().orEmpty()
        if (title.isEmpty() && text.isEmpty()) return
        val shown = "$title\n$text"
        if (sentNotes[sbn.key] == shown) return
        sentNotes[sbn.key] = shown
        // Every notification gets an id, so the computer can clear it here;
        // a message the computer may answer keeps its reply button under it too.
        val id = "n" + (++nextReply)
        noteKeys[id] = sbn.key
        val answer = Together.replyAction(n)
        if (answer != null) replies[id] = answer
        post(FromPhone.note(appName(sbn.packageName), title.take(120), text.take(300), id, answer != null))
    }

    override fun onReply(id: String, text: String) {
        main.post {
            val action = replies.remove(id) ?: return@post
            if (Together.answer(this, action, text)) Isle.pop(islet.island.Pop.Info(T.t("Reply sent from your computer")))
        }
    }

    override fun onDismiss(id: String) {
        main.post {
            val key = noteKeys.remove(id) ?: return@post
            replies.remove(id)
            try {
                cancelNotification(key)
            } catch (e: SecurityException) {
                // Notification access was withdrawn.
            }
        }
    }

    override fun onDesk(desk: islet.protocol.Desk) {
        Isle.desk(desk, Hub.computer ?: T.t("your computer"))
    }

    override fun onHandoff(handoff: islet.protocol.Handoff) {
        if (Store.handoff(this)) Isle.offer(handoff)
    }

    /** A button on the desk remote, for the computer. */
    fun remote(action: String) = post(FromPhone.remote(action))

    // ---- The screen: put down, picked up ------------------------------------------------

    private val screen = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                // Put down: what the phone was doing, for the computer to pick up.
                Intent.ACTION_SCREEN_OFF -> if (Store.handoff(this@IsletListener) && link?.connected == true) {
                    post(FromPhone.handoff(Isle.handoff()))
                }
                // Picked up: what the computer was doing, if it was left lately.
                Intent.ACTION_USER_PRESENT -> Isle.unlocked()
            }
        }
    }

    // ---- Photos and screenshots, for the computer -------------------------------------------

    private val photos = object : ContentObserver(main) {
        override fun onChange(selfChange: Boolean) = checkPhoto()
    }
    private var photosWatched = false
    private var lastPhoto = 0L

    private fun canReadPhotos() = checkSelfPermission(
        if (Build.VERSION.SDK_INT >= 33) android.Manifest.permission.READ_MEDIA_IMAGES else android.Manifest.permission.READ_EXTERNAL_STORAGE,
    ) == PackageManager.PERMISSION_GRANTED

    /** Watch for new photos only while they're wanted, allowed, and a computer is connected. */
    private fun watchPhotos(on: Boolean) {
        val want = on && Store.sendPhotos(this) && canReadPhotos()
        if (want == photosWatched) return
        photosWatched = want
        if (want) {
            contentResolver.registerContentObserver(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, photos)
        } else {
            contentResolver.unregisterContentObserver(photos)
        }
    }

    /** A screenshot or a camera photo taken just now: smaller, as a JPEG, in parts. */
    private fun checkPhoto() {
        val current = link ?: return
        if (!current.connected) return
        val since = System.currentTimeMillis() / 1000 - 15
        @Suppress("DEPRECATION")
        val folder = if (Build.VERSION.SDK_INT >= 29) MediaStore.Images.Media.RELATIVE_PATH else MediaStore.Images.Media.DATA
        val found = try {
            contentResolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                arrayOf(MediaStore.Images.Media._ID, MediaStore.Images.Media.DISPLAY_NAME, folder),
                "${MediaStore.Images.Media.DATE_ADDED} >= ?",
                arrayOf(since.toString()),
                "${MediaStore.Images.Media.DATE_ADDED} DESC",
            )?.use { c -> if (c.moveToFirst()) Triple(c.getLong(0), c.getString(1).orEmpty(), c.getString(2).orEmpty()) else null }
        } catch (e: Exception) {
            null
        } ?: return
        val (id, name, path) = found
        val screenshot = name.contains("screenshot", true) || path.contains("screenshot", true)
        // Only what you took: screenshots and the camera's photos, not saved images.
        if (id == lastPhoto || !(screenshot || path.contains("DCIM", true))) return
        lastPhoto = id
        val uri = android.content.ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)
        try {
            sender?.execute { sendPhoto(current, uri, name, screenshot) }
        } catch (e: java.util.concurrent.RejectedExecutionException) {
            // Shutting down.
        }
    }

    private fun sendPhoto(current: Link, uri: android.net.Uri, name: String, screenshot: Boolean) {
        val jpeg = Photos.shrink(contentResolver, uri) ?: return
        val parts = Photos.parts(jpeg)
        val photoId = "p" + System.nanoTime().toString(36)
        val jpgName = name.substringBeforeLast('.') + ".jpg"
        parts.forEachIndexed { i, data -> current.send(FromPhone.photo(photoId, jpgName, screenshot, i, parts.size, data)) }
    }

    override fun onRing() {
        main.post { Together.ring(this) }
    }

    override fun onSend(text: String) {
        main.post { Together.received(this, Hub.computer ?: T.t("your computer"), text) }
    }

    /** Text from the Share menu, for the computer. False when it isn't connected. */
    fun share(text: String): Boolean {
        val current = link ?: return false
        if (!current.connected) return false
        post(FromPhone.share(text))
        return true
    }

    // ---- Directions -------------------------------------------------------------

    /** A maps app's turn-by-turn notification, for the computer's island. */
    private fun directions(sbn: StatusBarNotification) {
        if (!Store.sendNav(this)) return
        val facts = Isle.facts(sbn) ?: return
        val kind = Notes.classify(facts, packageName)
        if (kind !is NoteKind.Navigation) {
            if (sbn.key == navKey) endNav()
            return
        }
        navKey = sbn.key
        sendNav(facts.app, kind.title.trim().take(80), kind.text.trim().take(200))
    }

    private fun sendNav(app: String, title: String, text: String) {
        val key = "$app|$title|$text"
        if (key == lastNav) return
        lastNav = key
        post(FromPhone.nav(app, title, text))
    }

    private fun endNav() {
        navKey = null
        sendNav("", "", "")
    }

    /** Just connected (or switched on): send the directions running now, if any. */
    private fun resendNav() {
        navKey = null
        val shown = try {
            activeNotifications.orEmpty()
        } catch (e: SecurityException) {
            emptyArray()
        }
        shown.forEach { directions(it) }
        if (navKey == null) sendNav("", "", "")
    }

    // ---- Calls ------------------------------------------------------------------

    /** A call notification's buttons, which the computer can press. */
    private data class CallButtons(val answer: PendingIntent?, val decline: PendingIntent?, val hangUp: PendingIntent?)

    /** A call ringing or going on, for the computer's island. */
    private fun call(sbn: StatusBarNotification) {
        if (!Store.sendCalls(this)) return
        val facts = Isle.facts(sbn) ?: return
        val kind = Notes.classify(facts, packageName)
        if (kind !is NoteKind.Call) {
            if (sbn.key == callKey) endCall()
            return
        }
        val n = sbn.notification ?: return
        // CallStyle's own buttons, else the notification's buttons by their names.
        val (answer, decline, hangUp) = Isle.callIntents(n)
        fun named(words: List<String>) = n.actions.orEmpty().firstOrNull { a ->
            val title = a.title?.toString()?.lowercase().orEmpty()
            a.actionIntent != null && words.any { title.contains(it) }
        }?.actionIntent
        callButtons = if (kind.incoming) {
            CallButtons(answer ?: named(ANSWER_WORDS), decline ?: named(DECLINE_WORDS), null)
        } else {
            CallButtons(null, null, hangUp ?: decline ?: named(HANG_UP_WORDS))
        }
        callKey = sbn.key
        val secs = if (!kind.incoming && kind.since > 0) (System.currentTimeMillis() - kind.since) / 1000.0 else 0.0
        sendCall(kind.name.take(80), facts.app, if (kind.incoming) "ringing" else "ongoing", secs)
    }

    private fun sendCall(name: String, app: String, state: String, secs: Double) {
        val b = callButtons
        // The same call in the same state isn't news (its clock is the computer's to keep).
        val key = "$name|$app|$state|${b.answer != null}|${b.decline != null}|${b.hangUp != null}"
        if (key == lastCall) return
        lastCall = key
        post(FromPhone.call(name, app, state, secs, b.answer != null, b.decline != null, b.hangUp != null))
    }

    private fun endCall() {
        callKey = null
        callButtons = CallButtons(null, null, null)
        sendCall("", "", "ended", 0.0)
    }

    /** Just connected (or switched on): send the call going on now, if any. */
    private fun resendCall() {
        callKey = null
        val shown = try {
            activeNotifications.orEmpty()
        } catch (e: SecurityException) {
            emptyArray()
        }
        shown.forEach { call(it) }
        if (callKey == null) endCall()
    }

    override fun onCallAction(action: String) {
        main.post {
            val b = callButtons
            val intent = when (action) {
                "answer" -> b.answer
                "decline" -> b.decline
                "hang_up" -> b.hangUp
                else -> null
            } ?: return@post
            try {
                intent.send()
            } catch (e: PendingIntent.CanceledException) {
                // The call ended meanwhile.
            }
        }
    }

    // ---- Music --------------------------------------------------------------

    /** Follow the session that is playing, or else the first one. */
    private fun pickSession() {
        val sessions = try {
            getSystemService(MediaSessionManager::class.java)
                ?.getActiveSessions(ComponentName(this, IsletListener::class.java))
                .orEmpty()
        } catch (e: SecurityException) {
            emptyList()
        }
        val chosen = sessions.firstOrNull { it.playbackState?.state == PlaybackState.STATE_PLAYING } ?: sessions.firstOrNull()
        if (chosen?.sessionToken != controller?.sessionToken) {
            controller?.unregisterCallback(mediaCallback)
            controller = chosen
            chosen?.registerCallback(mediaCallback, main)
        }
        Isle.media(controller)
        sendMedia()
    }

    private fun sendMedia() {
        val c = controller
        val metadata = c?.metadata
        val state = c?.playbackState
        val title = if (Store.sendMedia(this)) metadata?.getString(MediaMetadata.METADATA_KEY_TITLE).orEmpty() else ""
        if (title.isEmpty()) {
            if (lastMedia != "none") {
                lastMedia = "none"
                post(FromPhone.media("", "", "", false, 0.0, 0.0))
            }
            return
        }
        val artist = metadata?.getString(MediaMetadata.METADATA_KEY_ARTIST)
            ?: metadata?.getString(MediaMetadata.METADATA_KEY_ALBUM_ARTIST)
            ?: ""
        val duration = (metadata?.getLong(MediaMetadata.METADATA_KEY_DURATION) ?: 0L).coerceAtLeast(0L) / 1000.0
        val playing = state?.state == PlaybackState.STATE_PLAYING
        // The position is as of its last update: bring it up to now.
        var position = (state?.position ?: 0L).coerceAtLeast(0L) / 1000.0
        if (state != null && playing && state.lastPositionUpdateTime > 0) {
            position += (SystemClock.elapsedRealtime() - state.lastPositionUpdateTime) / 1000.0 * state.playbackSpeed
        }
        if (duration > 0) position = position.coerceIn(0.0, duration)
        // The same song in the same state within a second or two isn't news.
        val key = "$title|$artist|$playing|$duration|${(position / 3).toLong()}"
        if (key == lastMedia) return
        lastMedia = key
        post(FromPhone.media(title.take(200), artist.take(200), appName(c?.packageName), playing, duration, position))
    }

    // ---- Battery ------------------------------------------------------------

    private fun sendBattery(intent: Intent) {
        val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
        if (level < 0 || scale <= 0) return
        val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
        val charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
        val percent = level * 100 / scale
        val key = "$percent|$charging"
        if (key == lastBattery) return
        lastBattery = key
        post(FromPhone.battery(percent, charging))
    }

    companion object {
        private val ANSWER_WORDS = listOf("answer", "accept")
        private val DECLINE_WORDS = listOf("decline", "reject")
        private val HANG_UP_WORDS = listOf("hang up", "end call", "end")

        /** The running service, if Android has started it. */
        @Volatile var instance: IsletListener? = null
    }
}
