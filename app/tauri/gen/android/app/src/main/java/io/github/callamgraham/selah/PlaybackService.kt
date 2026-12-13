package io.github.callamgraham.selah

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import app.tauri.Logger

/**
 * Keeps the app running while something is in the player, and shows it to
 * Android: the notification, the lock screen, headphone buttons. It plays
 * nothing itself; the Rust engine does, and is told what the user asked for.
 */
class PlaybackService : Service() {
  companion object {
    private const val NOTIFICATION = 1
    private const val CHANNEL = "playback"
    private const val ACTION = "action"

    var onAction: ((action: String, positionMs: Long) -> Unit)? = null
    private var now: NowPlaying? = null
    private var running: PlaybackService? = null

    fun show(context: Context, playing: NowPlaying) {
      now = playing
      val service = running
      if (service != null) {
        service.update()
        return
      }
      try {
        context.startForegroundService(Intent(context, PlaybackService::class.java))
      } catch (e: IllegalStateException) {
        // Not allowed from the background. Playback goes on while it can.
        Logger.error("cannot start the playback service: ${e.message}")
      }
    }

    fun hide(context: Context) {
      now = null
      context.stopService(Intent(context, PlaybackService::class.java))
    }
  }

  private lateinit var session: MediaSession
  private lateinit var audio: AudioManager
  private lateinit var focus: AudioFocusRequest
  private lateinit var awake: PowerManager.WakeLock
  private lateinit var wifi: WifiManager.WifiLock
  private var hasFocus = false
  private var resumeOnFocus = false

  /** Headphones pulled out. */
  private val becomingNoisy = object : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = act("pause")
  }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onCreate() {
    super.onCreate()
    getSystemService(NotificationManager::class.java).createNotificationChannel(
      NotificationChannel(CHANNEL, getString(R.string.playback), NotificationManager.IMPORTANCE_LOW)
    )
    session = MediaSession(this, "selah").apply {
      setCallback(object : MediaSession.Callback() {
        override fun onPlay() = act("play")
        override fun onPause() = act("pause")
        override fun onSkipToNext() = act("next")
        override fun onSkipToPrevious() = act("previous")
        override fun onStop() = act("stop")
        override fun onSeekTo(positionMs: Long) = act("seek", positionMs)
      })
      isActive = true
    }
    audio = getSystemService(AudioManager::class.java)
    focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
      .setAudioAttributes(
        AudioAttributes.Builder()
          .setUsage(AudioAttributes.USAGE_MEDIA)
          .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
          .build()
      )
      .setOnAudioFocusChangeListener(::focusChanged)
      .build()
    awake = getSystemService(PowerManager::class.java)
      .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "selah:playback")
    @Suppress("DEPRECATION") // Its replacement only works with the screen on.
    val mode = WifiManager.WIFI_MODE_FULL_HIGH_PERF
    wifi = applicationContext.getSystemService(WifiManager::class.java).createWifiLock(mode, "selah:playback")
    registerReceiver(becomingNoisy, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
    running = this
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    // Android wants the notification within seconds of the start, even when
    // there is nothing left to show.
    update()
    intent?.getStringExtra(ACTION)?.let { act(it) }
    if (now == null) stopSelf()
    return START_NOT_STICKY
  }

  override fun onDestroy() {
    running = null
    unregisterReceiver(becomingNoisy)
    audio.abandonAudioFocusRequest(focus)
    if (awake.isHeld) awake.release()
    if (wifi.isHeld) wifi.release()
    session.release()
    super.onDestroy()
  }

  private fun act(action: String, positionMs: Long = 0) {
    // What the user does decides what happens after a phone call.
    resumeOnFocus = false
    onAction?.invoke(action, positionMs)
  }

  private fun focusChanged(change: Int) {
    when (change) {
      AudioManager.AUDIOFOCUS_GAIN -> {
        hasFocus = true
        if (resumeOnFocus) act("play")
      }
      AudioManager.AUDIOFOCUS_LOSS -> {
        hasFocus = false
        act("pause")
      }
      AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
        val playing = now?.playing == true
        act("pause")
        resumeOnFocus = playing
      }
      // To be quieter for a moment is something Android does for us.
    }
  }

  fun update() {
    val now = now
    val playing = now?.playing == true
    if (playing) {
      if (!hasFocus) hasFocus = audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
      if (!awake.isHeld) awake.acquire()
      if (!wifi.isHeld) wifi.acquire()
    } else {
      if (awake.isHeld) awake.release()
      if (wifi.isHeld) wifi.release()
    }
    if (now != null) {
      session.setMetadata(
        MediaMetadata.Builder()
          .putString(MediaMetadata.METADATA_KEY_TITLE, now.title)
          .putString(MediaMetadata.METADATA_KEY_ARTIST, now.artist)
          .putLong(MediaMetadata.METADATA_KEY_DURATION, now.durationMs)
          .build()
      )
      session.setPlaybackState(
        PlaybackState.Builder()
          .setActions(
            PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE or
              PlaybackState.ACTION_SKIP_TO_NEXT or PlaybackState.ACTION_SKIP_TO_PREVIOUS or
              PlaybackState.ACTION_SEEK_TO or PlaybackState.ACTION_STOP
          )
          .setState(
            if (playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
            now.positionMs,
            if (playing) 1f else 0f
          )
          .build()
      )
    }
    val notification = notification(now, playing)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
    } else {
      startForeground(NOTIFICATION, notification)
    }
  }

  private fun notification(now: NowPlaying?, playing: Boolean): Notification {
    val open = PendingIntent.getActivity(
      this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE
    )
    return Notification.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_playback)
      .setContentTitle(now?.title ?: getString(R.string.app_name))
      .setContentText(now?.artist)
      .setContentIntent(open)
      .setOngoing(playing)
      .setVisibility(Notification.VISIBILITY_PUBLIC)
      .addAction(button("previous", R.string.previous, android.R.drawable.ic_media_previous))
      .addAction(
        if (playing) button("pause", R.string.pause, android.R.drawable.ic_media_pause)
        else button("play", R.string.play, android.R.drawable.ic_media_play)
      )
      .addAction(button("next", R.string.next, android.R.drawable.ic_media_next))
      .setStyle(Notification.MediaStyle().setMediaSession(session.sessionToken).setShowActionsInCompactView(0, 1, 2))
      .build()
  }

  private fun button(action: String, label: Int, icon: Int): Notification.Action {
    val intent = Intent(this, PlaybackService::class.java).setAction(action).putExtra(ACTION, action)
    val pending = PendingIntent.getService(this, 0, intent, PendingIntent.FLAG_IMMUTABLE)
    return Notification.Action.Builder(Icon.createWithResource(this, icon), getString(label), pending).build()
  }
}
