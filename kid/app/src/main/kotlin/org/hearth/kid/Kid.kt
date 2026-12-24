// Hearth Kid: the child's phone. Pairs with the family PC as this child's phone and reports
// time per app every 30 minutes; the parent sees it in the Hearth app's week view. It can't
// change anything on the PC and receives nothing meant for parents.
// App limits and allowed hours are enforced on the phone (Limits.kt); the school route waits
// for the location spike (SpikeActivity).
package org.hearth.kid

import android.app.Activity
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.app.usage.UsageStatsManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.time.LocalDate
import java.time.ZoneId

/** The Rust core (kid/rust): each call returns "" on success, else the error in words. */
object Native {
    init { System.loadLibrary("hearth_kid") }
    @JvmStatic external fun pair(dir: String, code: String, name: String): String
    @JvmStatic external fun paired(dir: String): String
    @JvmStatic external fun report(dir: String, day: String, apps: String, rules: String, limits: String): String
    /** The newest rules from the PC as JSON ("{…"), "" if none came, else the error. */
    @JvmStatic external fun rules(dir: String): String
}

private const val JOB = 2
private const val EVERY_MS = 30 * 60_000L

fun note(ctx: Context, line: String) = File(ctx.filesDir, "last.txt").writeText(line)
fun lastNote(ctx: Context) = File(ctx.filesDir, "last.txt").takeIf { it.exists() }?.readText() ?: ""

/** Today's foreground time per app (by its name), from midnight, as `[{"app", "seconds"}]`.
 *  Only apps with a launcher icon: not the home screen, Hearth Kid or background services. */
fun todayUsage(ctx: Context): JSONArray {
    val midnight = LocalDate.now().atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli()
    val stats = ctx.getSystemService(UsageStatsManager::class.java).queryAndAggregateUsageStats(midnight, System.currentTimeMillis())
    val pm = ctx.packageManager
    val home = pm.resolveActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME), 0)?.activityInfo?.packageName
    val byName = mutableMapOf<String, Long>()
    for ((pkg, s) in stats) {
        val sec = s.totalTimeInForeground / 1000
        if (sec <= 0 || pkg == ctx.packageName || pkg == home || pm.getLaunchIntentForPackage(pkg) == null) continue
        val name = try { pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)).toString() } catch (e: Exception) { pkg }
        byName[name] = (byName[name] ?: 0) + sec
    }
    return JSONArray(byName.map { (app, sec) -> JSONObject().put("app", app).put("seconds", sec) })
}

/** Fetch newer rules from the PC, if it sent any. Returns "" or the error. */
fun fetchRules(ctx: Context): String {
    val got = Native.rules(ctx.filesDir.path)
    if (got.startsWith("{")) KidRules.file(ctx).writeText(got)
    return if (got.startsWith("{")) "" else got
}

/** Newer rules first, then today's totals with the rules version this phone has (the PC
 *  answers an old version with new rules, picked up a few seconds later). */
fun sendReport(ctx: Context): String {
    fetchRules(ctx)
    val err = Native.report(ctx.filesDir.path, LocalDate.now().toString(), todayUsage(ctx).toString(), KidRules.load(ctx)?.version ?: "", if (limitsOn(ctx)) "on" else "off")
    note(ctx, if (err.isEmpty()) "Last report: ${java.time.LocalTime.now().withNano(0)}" else "Last report failed: $err")
    if (err.isEmpty()) {
        Thread.sleep(5_000)
        fetchRules(ctx)
    }
    lockDown(ctx)
    return err
}

fun schedule(ctx: Context) {
    val job = JobInfo.Builder(JOB, ComponentName(ctx, ReportJob::class.java))
        .setPeriodic(EVERY_MS)
        .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
        .setPersisted(true)
        .build()
    ctx.getSystemService(JobScheduler::class.java).schedule(job)
}

/** One report as soon as there's a network (app limits were just switched off). */
fun reportSoon(ctx: Context) {
    val job = JobInfo.Builder(JOB + 1, ComponentName(ctx, ReportJob::class.java))
        .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
        .build()
    ctx.getSystemService(JobScheduler::class.java).schedule(job)
}

/** Every 30 minutes, when online: today's totals to the PC. */
class ReportJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        Thread { sendReport(this); jobFinished(params, false) }.start()
        return true
    }

    override fun onStopJob(params: JobParameters) = true
}

class KidActivity : Activity() {
    private lateinit var status: TextView
    private lateinit var code: EditText
    private lateinit var unlock: Button
    private val dir get() = filesDir.path

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val col = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(32, 64, 32, 32) }
        status = TextView(this).apply { textSize = 16f }
        col.addView(status)
        fun button(label: String, onClick: () -> Unit) = Button(this).apply { text = label; setOnClickListener { onClick() } }.also { col.addView(it) }
        button("Allow usage access") { startActivity(Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS)) }
        button("Turn on app limits") { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) }
        button("No battery limits") { startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName"))) }
        code = EditText(this).apply { hint = "Paste or share here the code from: sudo hearthd pair --child <name>" }
        col.addView(code)
        button("Pair with the family PC") { pair() }
        button("Send report now") { work { sendReport(this) } }
        unlock = button("Remove the device lock") { release(this); show() }
        button("Location test (Phase 7 spike)") { startActivity(Intent(this, SpikeActivity::class.java)) }
        setContentView(ScrollView(this).apply { addView(col) })
        shared(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        shared(intent)
    }

    /** The pairing code shared from another app (the camera's QR result): fill it in. */
    private fun shared(i: Intent?) {
        if (i?.action == Intent.ACTION_SEND) i.getStringExtra(Intent.EXTRA_TEXT)?.let { code.setText(it.trim()) }
    }

    override fun onResume() {
        super.onResume()
        if (Native.paired(dir).isNotEmpty()) schedule(this)
        show()
    }

    /** Off the main thread (network), then refresh the screen. */
    private fun work(f: () -> String) {
        status.text = "Working…"
        Thread { val err = f(); runOnUiThread { show(); if (err.isNotEmpty()) status.append("\n\n$err") } }.start()
    }

    private fun pair() {
        val text = code.text.toString().trim()
        if (text.isEmpty()) return
        work {
            val err = Native.pair(dir, text, "${Build.MANUFACTURER} ${Build.MODEL}")
            if (err.isEmpty()) { schedule(this); sendReport(this) } else err
        }
    }

    private fun show() {
        val paired = Native.paired(dir).isNotEmpty()
        val usage = todayUsage(this).length() > 0
        val battery = getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(packageName)
        code.visibility = if (paired) android.view.View.GONE else android.view.View.VISIBLE
        val rules = KidRules.load(this)
        // Only where a parent has let go: teen mode (set in the parent app), or never paired.
        unlock.visibility = if (isOwner(this) && (rules?.teen == true || !paired)) android.view.View.VISIBLE else android.view.View.GONE
        val limits = rules?.apps?.map { (app, m) -> if (m == 0) "$app blocked" else "$app $m min" }?.joinToString(", ")
        status.text = listOf(
            if (paired) "Paired with the family PC." else "Not paired yet.",
            if (usage) "Usage access: on." else "Usage access: off (needed for reports).",
            if (limitsOn(this)) "App limits: on." else "App limits: off (turn on Hearth Kid in Accessibility).",
            when {
                rules == null -> ""
                rules.teen -> "Teen mode: nothing is blocked."
                else -> listOfNotNull(
                    "Allowed hours today: ${rules.hoursToday()?.replace("-", "–") ?: "any time"}",
                    limits?.takeIf { it.isNotEmpty() }?.let { "Limits: $it" },
                ).joinToString("\n")
            },
            if (isOwner(this)) "Device lock: on (Hearth Kid can't be removed)." else "",
            if (battery) "Battery limits: off." else "Battery limits: on (reports may be late).",
            lastNote(this),
        ).filter { it.isNotEmpty() }.joinToString("\n")
    }
}
