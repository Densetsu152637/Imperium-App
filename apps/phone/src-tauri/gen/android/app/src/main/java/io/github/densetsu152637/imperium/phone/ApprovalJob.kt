package io.github.densetsu152637.imperium.phone

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobParameters
import android.app.job.JobService
import android.content.Context
import android.content.Intent
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject

/** The native check (`src/background.rs`). The names here are the JNI names: R8 keeps them. */
internal object ApprovalCheck {
  external fun run(dataDir: String, tokens: String): String
}

/**
 * The periodic check for waiting approvals while the app is closed. The native code decides what to
 * post; this only decrypts the tokens for it and posts. Nothing here is logged.
 */
class ApprovalJob : JobService() {
  override fun onStartJob(params: JobParameters): Boolean {
    Thread {
      try {
        check(applicationContext)
      } catch (_: Exception) {
        // The next period tries again.
      } catch (_: UnsatisfiedLinkError) {
      }
      jobFinished(params, false)
    }.start()
    return true
  }

  override fun onStopJob(params: JobParameters): Boolean = false

  private fun check(context: Context) {
    System.loadLibrary("imperium_phone_lib")
    val tokens = JSONObject()
    for (computer in TokenVault.preferences(context).all.keys) {
      TokenVault.load(context, computer)?.let { tokens.put(computer, it) }
    }
    val notes = JSONArray(ApprovalCheck.run(context.applicationInfo.dataDir, tokens.toString()))
    for (i in 0 until notes.length()) post(context, notes.getJSONObject(i))
  }

  private fun post(context: Context, note: JSONObject) {
    val manager = context.getSystemService(NotificationManager::class.java)
    val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      manager.createNotificationChannel(
        NotificationChannel(CHANNEL, "Approvals", NotificationManager.IMPORTANCE_DEFAULT)
      )
      Notification.Builder(context, CHANNEL)
    } else {
      @Suppress("DEPRECATION")
      Notification.Builder(context)
    }
    val open = PendingIntent.getActivity(
      context,
      0,
      Intent(context, MainActivity::class.java),
      PendingIntent.FLAG_IMMUTABLE,
    )
    builder
      .setSmallIcon(context.applicationInfo.icon)
      .setContentTitle(note.getString("title"))
      .setContentText(note.getString("body"))
      .setContentIntent(open)
      .setAutoCancel(true)
    manager.notify(note.getInt("id"), builder.build())
  }

  private companion object {
    const val CHANNEL = "approvals"
  }
}
