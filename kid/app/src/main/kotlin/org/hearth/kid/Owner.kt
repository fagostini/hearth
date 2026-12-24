// Optional lock-down for a phone set up for the child: with Hearth Kid as the device owner
// (one adb command on a freshly reset phone, see the README) the child can't uninstall it,
// boot into safe mode (where it wouldn't run) or add a second user without it. And if app
// limits are switched off in Accessibility, the apps that are blocked or out of time are
// suspended instead (greyed out), re-checked at every report.
// Teen mode lifts all of it; a factory reset is always possible (the parents then hear that
// the phone stopped reporting).
package org.hearth.kid

import android.app.admin.DeviceAdminReceiver
import android.app.admin.DevicePolicyManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.UserManager

class Admin : DeviceAdminReceiver()

private fun dpm(ctx: Context) = ctx.getSystemService(DevicePolicyManager::class.java)
private fun admin(ctx: Context) = ComponentName(ctx, Admin::class.java)
private val RESTRICTIONS = listOf(UserManager.DISALLOW_SAFE_BOOT, UserManager.DISALLOW_ADD_USER)

fun isOwner(ctx: Context) = dpm(ctx).isDeviceOwnerApp(ctx.packageName)

private fun launchable(ctx: Context) = ctx.packageManager
    .queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
    .map { it.activityInfo.packageName }.distinct().filter { it != ctx.packageName }

/** Bring the phone in line with the rules as they are now. Does nothing unless device owner. */
fun lockDown(ctx: Context) {
    if (!isOwner(ctx)) return
    val d = dpm(ctx)
    val a = admin(ctx)
    val teen = KidRules.load(ctx)?.teen == true
    try {
        d.setUninstallBlocked(a, ctx.packageName, !teen)
        for (r in RESTRICTIONS) if (teen) d.clearUserRestriction(a, r) else d.addUserRestriction(a, r)
        // With app limits on, the accessibility service closes apps to the minute; nothing
        // stays suspended. ponytail: suspension follows the 30-minute report, so an app
        // can run that much over its time while limits are switched off.
        val off = !limitsOn(ctx)
        val (block, free) = launchable(ctx).partition { off && blockedReason(ctx, it) != null }
        d.setPackagesSuspended(a, block.toTypedArray(), true)
        d.setPackagesSuspended(a, free.toTypedArray(), false)
    } catch (e: Exception) {
        note(ctx, "Device lock failed: ${e.message}")
    }
}

/** Give device owner up (to pass the phone on). Offered in teen mode or when not paired. */
fun release(ctx: Context) {
    if (!isOwner(ctx)) return
    val d = dpm(ctx)
    val a = admin(ctx)
    d.setPackagesSuspended(a, launchable(ctx).toTypedArray(), false)
    for (r in RESTRICTIONS) d.clearUserRestriction(a, r)
    d.setUninstallBlocked(a, ctx.packageName, false)
    @Suppress("DEPRECATION")
    d.clearDeviceOwnerApp(ctx.packageName)
}
