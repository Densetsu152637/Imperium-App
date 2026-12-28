package io.github.densetsu152637.imperium.phone

import android.app.Activity
import android.app.job.JobInfo
import android.app.job.JobScheduler
import android.content.ComponentName
import android.content.Context
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin

@InvokeArg
class SetArgs {
  var enabled: Boolean = false
}

/** Schedules or cancels [ApprovalJob]. Only the Rust side calls it, never the page. */
@TauriPlugin
class BackgroundCheck(private val activity: Activity) : Plugin(activity) {
  @Command
  fun set(invoke: Invoke) {
    try {
      val scheduler = activity.getSystemService(Context.JOB_SCHEDULER_SERVICE) as JobScheduler
      if (!invoke.parseArgs(SetArgs::class.java).enabled) {
        scheduler.cancel(JOB_ID)
      } else if (scheduler.allPendingJobs.none { it.id == JOB_ID }) {
        // Scheduling a pending job again would restart its period.
        val job = JobInfo.Builder(JOB_ID, ComponentName(activity, ApprovalJob::class.java))
          .setPeriodic(PERIOD_MILLIS)
          .setPersisted(true)
          .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
          .build()
        check(scheduler.schedule(job) == JobScheduler.RESULT_SUCCESS)
      }
      invoke.resolve()
    } catch (error: Exception) {
      // The scheduler's own words: component and permission names, nothing of the user's.
      invoke.reject("${error.javaClass.simpleName}: ${error.message}")
    }
  }

  private companion object {
    /** Also in `test/ci/android-e2e.sh`. */
    const val JOB_ID = 1501
    const val PERIOD_MILLIS = 15L * 60 * 1000
  }
}
