// Hearth Kid, Phase 7 spike (go/no-go for the school route and the kid phone agent).
// Answers, on the phone it runs on:
//  1. Does a proximity alert (framework LocationManager, no Google Play services) fire on
//     leaving and coming back while the app is in the background or killed?
//  2. Does a 15-minute background job get a location fix?
//  3. Can usage access read today's time per app?
// Everything goes to a log file shown on screen and shareable.
package org.hearth.kid

import android.Manifest
import android.app.Activity
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.app.usage.UsageStatsManager
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.PowerManager
import android.provider.Settings
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.io.File
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale

/** Append one timestamped line to the spike log. */
fun log(ctx: Context, line: String) {
    val t = SimpleDateFormat("MM-dd HH:mm:ss", Locale.ROOT).format(Date())
    File(ctx.filesDir, "spike.log").appendText("$t  $line\n")
}

fun device(): String =
    "${Build.MANUFACTURER} ${Build.MODEL}, Android ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT}), ${Build.DISPLAY}"

/** Best location provider this phone has: fused (no Play services needed since Android 12), else network, else GPS. */
fun provider(lm: LocationManager): String? =
    listOf(LocationManager.FUSED_PROVIDER, LocationManager.NETWORK_PROVIDER, LocationManager.GPS_PROVIDER)
        .firstOrNull { lm.allProviders.contains(it) && lm.isProviderEnabled(it) }

fun fix(ctx: Context, done: (Location?, String) -> Unit) {
    val lm = ctx.getSystemService(LocationManager::class.java)
    val p = provider(lm) ?: return done(null, "no location provider on")
    try {
        lm.getCurrentLocation(p, CancellationSignal(), ctx.mainExecutor) { done(it, p) }
    } catch (e: SecurityException) {
        done(null, "no permission: ${e.message}")
    }
}

class SpikeActivity : Activity() {
    private lateinit var out: TextView

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        out = TextView(this).apply { setTextIsSelectable(true); textSize = 12f }
        val col = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(24, 48, 24, 24) }
        fun button(label: String, onClick: () -> Unit) = col.addView(Button(this).apply { text = label; setOnClickListener { onClick(); show() } })
        button("1. Location: while using") { requestPermissions(arrayOf(Manifest.permission.ACCESS_FINE_LOCATION), 1) }
        button("2. Location: all the time") { requestPermissions(arrayOf(Manifest.permission.ACCESS_BACKGROUND_LOCATION), 2) }
        button("3. Usage access") { startActivity(Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS)) }
        button("4. No battery limits") {
            startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
        }
        button("Start test here (home)") { start() }
        button("Usage today") { usage() }
        button("Share log") {
            val text = File(filesDir, "spike.log").takeIf { it.exists() }?.readText() ?: ""
            startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text), "Share log"))
        }
        col.addView(out)
        setContentView(ScrollView(this).apply { addView(col) })
        show()
    }

    override fun onResume() {
        super.onResume()
        show()
    }

    override fun onRequestPermissionsResult(code: Int, perms: Array<out String>, results: IntArray) {
        log(this, "permission ${perms.joinToString()}: ${if (results.all { it == PackageManager.PERMISSION_GRANTED }) "granted" else "denied"}")
        show()
    }

    private fun granted(p: String) = checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    private fun show() {
        val pm = getSystemService(PowerManager::class.java)
        val head = listOf(
            device(),
            "fine location: ${granted(Manifest.permission.ACCESS_FINE_LOCATION)}, all the time: ${granted(Manifest.permission.ACCESS_BACKGROUND_LOCATION)}",
            "usage access: ${usageAllowed()}, battery limits off: ${pm.isIgnoringBatteryOptimizations(packageName)}",
            "provider: ${provider(getSystemService(LocationManager::class.java))}",
            "",
        ).joinToString("\n")
        val f = File(filesDir, "spike.log")
        out.text = head + (if (f.exists()) f.readLines().takeLast(200).reversed().joinToString("\n") else "No log yet.")
    }

    private fun usageAllowed(): Boolean {
        val now = System.currentTimeMillis()
        return getSystemService(UsageStatsManager::class.java).queryUsageStats(UsageStatsManager.INTERVAL_DAILY, now - 86_400_000, now).isNotEmpty()
    }

    /** A 150 m proximity alert around where the phone is now, and the 15-minute job. */
    private fun start() {
        log(this, "start: ${device()}")
        fix(this) { loc, p ->
            if (loc == null) return@fix log(this, "start: no fix ($p)").also { show() }
            log(this, "start: home = %.5f,%.5f ±%.0f m via %s".format(loc.latitude, loc.longitude, loc.accuracy, p))
            val pi = PendingIntent.getBroadcast(this, 0, Intent(this, ProximityReceiver::class.java), PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE)
            try {
                getSystemService(LocationManager::class.java).addProximityAlert(loc.latitude, loc.longitude, 150f, -1, pi)
                log(this, "start: proximity alert set (150 m). Walk away and back with the app closed.")
            } catch (e: SecurityException) {
                log(this, "start: proximity alert refused: ${e.message}")
            }
            show()
        }
        val job = JobInfo.Builder(1, ComponentName(this, LocationJob::class.java))
            .setPeriodic(15 * 60_000L)
            .setPersisted(true)
            .build()
        val r = getSystemService(JobScheduler::class.java).schedule(job)
        log(this, "start: 15-minute job ${if (r == JobScheduler.RESULT_SUCCESS) "scheduled" else "refused"}")
    }

    private fun usage() {
        val day = Calendar.getInstance().apply { set(Calendar.HOUR_OF_DAY, 0); set(Calendar.MINUTE, 0); set(Calendar.SECOND, 0) }.timeInMillis
        val stats = getSystemService(UsageStatsManager::class.java).queryAndAggregateUsageStats(day, System.currentTimeMillis())
        val top = stats.values.filter { it.totalTimeInForeground > 60_000 }.sortedByDescending { it.totalTimeInForeground }.take(10)
        if (top.isEmpty()) log(this, "usage: nothing (usage access off?)")
        top.forEach { log(this, "usage: ${it.packageName} ${it.totalTimeInForeground / 60_000} min") }
    }
}

/** Entering or leaving the 150 m circle. */
class ProximityReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val entering = intent.getBooleanExtra(LocationManager.KEY_PROXIMITY_ENTERING, false)
        log(ctx, "proximity: ${if (entering) "ARRIVED home" else "LEFT home"}")
    }
}

/** Every 15 minutes (as Android allows): one location fix, in the background. */
class LocationJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        fix(this) { loc, p ->
            log(this, if (loc == null) "job: no fix ($p)" else "job: fix ±%.0f m via %s, %d s old".format(loc.accuracy, p, (System.currentTimeMillis() - loc.time) / 1000))
            jobFinished(params, false)
        }
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        log(this, "job: stopped by Android before a fix")
        return true
    }
}
