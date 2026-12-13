package io.github.callamgraham.selah

import android.app.Activity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class Listen {
  lateinit var channel: Channel
}

@InvokeArg
class NowPlaying {
  lateinit var title: String
  var artist: String? = null
  var playing: Boolean = false
  var positionMs: Long = 0
  var durationMs: Long = -1
}

/**
 * Between the player, which is Rust, and what Android only offers to Java: a
 * service that keeps the app alive with the screen off, and the media controls.
 */
@TauriPlugin
class PlaybackPlugin(private val activity: Activity) : Plugin(activity) {
  /** Says where to send what the user does outside the app. */
  @Command
  fun listen(invoke: Invoke) {
    val channel = invoke.parseArgs(Listen::class.java).channel
    PlaybackService.onAction = { action, positionMs ->
      channel.send(JSObject().apply {
        put("action", action)
        put("positionMs", positionMs)
      })
    }
    invoke.resolve()
  }

  @Command
  fun show(invoke: Invoke) {
    PlaybackService.show(activity.applicationContext, invoke.parseArgs(NowPlaying::class.java))
    invoke.resolve()
  }

  @Command
  fun hide(invoke: Invoke) {
    PlaybackService.hide(activity.applicationContext)
    invoke.resolve()
  }
}
