package moe.rosmontis.hamster

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.AccessibilityServiceInfo
import android.content.ComponentName
import android.content.Context
import android.provider.Settings
import android.view.KeyEvent
import android.view.accessibility.AccessibilityEvent
import dev.hamster.input.InputBridge

/** Filters only physical keyboard events while a focused streaming capture is active. */
class KeyboardCaptureService : AccessibilityService() {
    override fun onServiceConnected() {
        serviceInfo = serviceInfo.apply { flags = flags or AccessibilityServiceInfo.FLAG_REQUEST_FILTER_KEY_EVENTS }
    }
    override fun onKeyEvent(event: KeyEvent): Boolean =
        getSharedPreferences("connection", 0).getBoolean("accessibility_keyboard", false) &&
            (InputBridge.dispatchCapturedKeyEvent(event) || InputBridge.dispatchKeyboardEvent(event))
    override fun onAccessibilityEvent(event: AccessibilityEvent?) {}
    override fun onInterrupt() { InputBridge.releaseKeyboardState() }
    override fun onDestroy() {
        InputBridge.releaseKeyboardState()
        super.onDestroy()
    }
    companion object {
        fun isEnabled(context: Context): Boolean {
            val expected = ComponentName(context, KeyboardCaptureService::class.java)
            val enabledServices = Settings.Secure.getString(
                context.contentResolver,
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
            ) ?: return false
            return enabledServices.split(':').any { flattened ->
                ComponentName.unflattenFromString(flattened) == expected
            }
        }
    }
}
