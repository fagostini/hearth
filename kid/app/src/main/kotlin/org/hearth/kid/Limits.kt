// App limits and allowed hours on the child's phone, as the PC sends them (KidRules).
// An accessibility service sees which app comes to the front (window changes only, no screen
// content) and sends the child to the home screen when that app's time is up, it's blocked, or
// it's outside the allowed hours. The phone, messages and Hearth Kid always stay usable.
// A child can turn the service off in Settings. Then a report goes at once and the parents
// get an alert; uninstalling Hearth Kid shows as reports stopping, which the PC alerts about
// after 6 hours. With Hearth Kid as device owner (Owner.kt) neither gets them anywhere.
package org.hearth.kid

import android.accessibilityservice.AccessibilityService
import android.app.usage.UsageEvents
import android.app.usage.UsageStatsManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.provider.Telephony
import android.telecom.TelecomManager
import android.view.accessibility.AccessibilityEvent
import android.widget.Toast
import org.json.JSONObject
import java.io.File
import java.time.LocalDate
import java.time.LocalTime
import java.time.ZoneId

/** The rules last received from the PC (rules.json), or null before the first. */
class KidRules(val version: String, val apps: Map<String, Int>, val allowed: Set<String>, val hours: List<String?>, val teen: Boolean) {
    /** Today's allowed hours ("07:00-20:00"), or null for any time. */
    fun hoursToday(): String? = hours.getOrNull(LocalDate.now().dayOfWeek.value - 1)

    fun insideHours(now: LocalTime = LocalTime.now()): Boolean {
        val (a, b) = (hoursToday() ?: return true).split("-").map { LocalTime.parse(it) }
        return !now.isBefore(a) && now.isBefore(b)
    }

    companion object {
        fun file(ctx: Context) = File(ctx.filesDir, "rules.json")

        fun load(ctx: Context): KidRules? = try {
            val j = JSONObject(file(ctx).readText())
            val apps = j.getJSONArray("apps")
            val allowed = j.getJSONArray("allowed")
            val hours = j.getJSONArray("hours")
            KidRules(
                j.getString("version"),
                (0 until apps.length()).associate { apps.getJSONObject(it).let { a -> a.getString("app") to a.getInt("minutes") } },
                (0 until allowed.length()).map { allowed.getString(it) }.toSet(),
                (0 until hours.length()).map { if (hours.isNull(it)) null else hours.getString(it) },
                j.getBoolean("teen"),
            )
        } catch (e: Exception) {
            null
        }
    }
}

/** Seconds `pkg` has been in front today, including a visit that's still going on. An app
 *  is in front while any of its activities is resumed (one pausing as the next resumes is
 *  the same visit). */
fun usedToday(ctx: Context, pkg: String): Long {
    val midnight = LocalDate.now().atStartOfDay(ZoneId.systemDefault()).toInstant().toEpochMilli()
    val now = System.currentTimeMillis()
    val events = ctx.getSystemService(UsageStatsManager::class.java).queryEvents(midnight, now)
    val e = UsageEvents.Event()
    val open = mutableSetOf<String>()
    var total = 0L
    var since = 0L
    while (events.getNextEvent(e)) {
        if (e.packageName != pkg) continue
        when (e.eventType) {
            UsageEvents.Event.ACTIVITY_RESUMED -> {
                if (open.isEmpty()) since = e.timeStamp
                open += e.className ?: ""
            }
            UsageEvents.Event.ACTIVITY_PAUSED, UsageEvents.Event.ACTIVITY_STOPPED ->
                if (open.remove(e.className ?: "") && open.isEmpty()) total += e.timeStamp - since
        }
    }
    if (open.isNotEmpty()) total += now - since
    return total / 1000
}

/** The app in front now: the last one with an activity resumed and not paused since. */
fun frontApp(ctx: Context): String? {
    val now = System.currentTimeMillis()
    val events = ctx.getSystemService(UsageStatsManager::class.java).queryEvents(now - 6 * 3_600_000L, now)
    val e = UsageEvents.Event()
    val open = linkedMapOf<String, String>() // activity -> package, in resume order
    while (events.getNextEvent(e)) {
        val key = "${e.packageName}/${e.className}"
        when (e.eventType) {
            UsageEvents.Event.ACTIVITY_RESUMED -> { open.remove(key); open[key] = e.packageName }
            UsageEvents.Event.ACTIVITY_PAUSED, UsageEvents.Event.ACTIVITY_STOPPED -> open.remove(key)
        }
    }
    return open.values.lastOrNull()
}

fun appLabel(ctx: Context, pkg: String): String = try {
    ctx.packageManager.let { it.getApplicationLabel(it.getApplicationInfo(pkg, 0)).toString() }
} catch (e: Exception) {
    pkg
}

/** Why `pkg` may not be used now, or null if it may. */
fun blockedReason(ctx: Context, pkg: String): String? {
    val r = KidRules.load(ctx) ?: return null
    if (r.teen) return null
    val pm = ctx.packageManager
    val always = setOfNotNull(
        ctx.packageName,
        "com.android.systemui",
        pm.resolveActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME), 0)?.activityInfo?.packageName,
        ctx.getSystemService(TelecomManager::class.java)?.defaultDialerPackage,
        Telephony.Sms.getDefaultSmsPackage(ctx),
    )
    // Keyboards, system dialogs and the like have no launcher icon: never closed.
    if (pkg in always || pm.getLaunchIntentForPackage(pkg) == null) return null
    val name = appLabel(ctx, pkg)
    if (name in r.allowed) return null
    if (!r.insideHours()) return "Outside your allowed hours (${r.hoursToday()?.replace("-", "–")})."
    val minutes = r.apps[name] ?: return null
    if (minutes == 0) return "$name is blocked."
    return if (usedToday(ctx, pkg) >= minutes * 60L) "$name: time's up for today ($minutes min)." else null
}

fun limitsOn(ctx: Context): Boolean {
    val me = ComponentName(ctx, LimitService::class.java).flattenToString()
    val on = Settings.Secure.getString(ctx.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES) ?: ""
    return on.split(':').any { it.equals(me, ignoreCase = true) }
}

class LimitService : AccessibilityService() {
    private val tick = Handler(Looper.getMainLooper())

    /** Also every minute: an app whose time runs out while it's open. */
    private val check = object : Runnable {
        override fun run() {
            frontApp(this@LimitService)?.let(::enforce)
            tick.postDelayed(this, 60_000)
        }
    }

    override fun onServiceConnected() {
        lockDown(this) // back on: nothing stays suspended
        tick.postDelayed(check, 60_000)
    }

    override fun onAccessibilityEvent(e: AccessibilityEvent) {
        if (e.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        enforce(e.packageName?.toString() ?: return)
    }

    private fun enforce(pkg: String) {
        val why = blockedReason(this, pkg) ?: return
        performGlobalAction(GLOBAL_ACTION_HOME)
        Toast.makeText(this, why, Toast.LENGTH_LONG).show()
    }

    override fun onInterrupt() {}

    /** Switched off in Accessibility: tell the PC now, not at the next 30-minute report. */
    override fun onUnbind(intent: Intent?): Boolean {
        lockDown(this) // device owner: suspend what the service would have closed
        reportSoon(this)
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        tick.removeCallbacks(check)
        super.onDestroy()
    }
}
