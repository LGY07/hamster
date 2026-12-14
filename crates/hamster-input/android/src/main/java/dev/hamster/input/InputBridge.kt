package dev.hamster.input

import android.content.Context
import android.hardware.input.InputManager
import android.hardware.usb.UsbManager
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** Companion API adapter. The host loads its JNI library before constructing this class.
 * All listeners belong to a dedicated streaming View; host activity dispatch/accessibility
 * code can forward KeyEvents to onKey when it has the required OS authorization.
 */
class InputBridge(private val context: Context, private val view: View, private val token: Long) :
    InputManager.InputDeviceListener, AutoCloseable {
    private val main = Handler(Looper.getMainLooper())
    private val manager = context.getSystemService(InputManager::class.java)
    private val closed = AtomicBoolean(false)
    private val started = mutableSetOf<Int>()
    private val pendingStarts = mutableSetOf<Int>()
    private val knownDevices = mutableMapOf<Int, Pair<String, String>>()
    private val contacts = mutableMapOf<Int, MutableSet<Int>>()
    private var accepting = true
    private var pointerSuspended = false
    private val heldButtons = mutableMapOf<Int, Int>()
    private val scrollX = mutableMapOf<Int, Float>()
    private val scrollY = mutableMapOf<Int, Float>()
    private val focus = View.OnFocusChangeListener { _, focused ->
        if (!focused) {
            heldButtons.clear(); scrollX.clear(); scrollY.clear(); contacts.clear()
            view.releasePointerCapture()
            emit(JSONObject().put("type", "focus_lost"))
        } else if (started.any { manager.getInputDevice(it)?.let(::mouse) == true }) {
            view.requestPointerCapture()
        }
    }
    init {
        check(Looper.myLooper() == Looper.getMainLooper()) { "Construct InputBridge on the UI thread" }
        view.isFocusableInTouchMode = true
        view.setOnKeyListener { _, _, event -> onKey(event) }
        view.setOnTouchListener { _, event -> onMotion(event) }
        view.setOnGenericMotionListener { _, event -> onMotion(event) }
        view.setOnCapturedPointerListener { _, event -> onMotion(event) }
        view.onFocusChangeListener = focus
        manager.registerInputDeviceListener(this, main)
        manager.inputDeviceIds.forEach(::onInputDeviceAdded)
        active = java.lang.ref.WeakReference(this)
    }
    private fun emit(value: JSONObject): Boolean = !closed.get() && nativeEvent(token, value.toString())
    private fun source(device: InputDevice, source: Int) = device.supportsSource(source)
    private fun mouse(device: InputDevice) = source(device, InputDevice.SOURCE_MOUSE) || source(device, InputDevice.SOURCE_MOUSE_RELATIVE)
    override fun onInputDeviceAdded(deviceId: Int) {
        val device = manager.getInputDevice(deviceId) ?: return
        val kinds = JSONArray()
        if (source(device, InputDevice.SOURCE_KEYBOARD)) kinds.put("keyboard")
        if (mouse(device)) kinds.put("mouse")
        if (source(device, InputDevice.SOURCE_TOUCHPAD)) kinds.put("touchpad")
        if (source(device, InputDevice.SOURCE_TOUCHSCREEN)) kinds.put("touchscreen")
        val identity = device.name to kinds.toString()
        // Pointer capture changes MOUSE to MOUSE_RELATIVE and emits a device change.
        // Preserve an unchanged logical device instead of releasing and recapturing it.
        if (knownDevices[deviceId] == identity) return
        if (knownDevices.containsKey(deviceId)) onInputDeviceRemoved(deviceId)
        knownDevices[deviceId] = identity
        emit(JSONObject().put("type", "added").put("os_id", deviceId).put("name", device.name).put("kinds", kinds))
    }
    override fun onInputDeviceRemoved(deviceId: Int) {
        knownDevices.remove(deviceId); contacts.clear()
        pendingStarts.remove(deviceId)
        started.remove(deviceId); heldButtons.remove(deviceId); scrollX.remove(deviceId); scrollY.remove(deviceId)
        emit(JSONObject().put("type", "removed").put("os_id", deviceId))
        if (started.none { manager.getInputDevice(it)?.let(::mouse) == true }) view.releasePointerCapture()
    }
    override fun onInputDeviceChanged(deviceId: Int) {
        onInputDeviceAdded(deviceId)
    }
    /** A pending focus/pointer request returns false; the capture worker retries without blocking other devices. */
    fun start(deviceId: Int): Boolean {
        if (Looper.myLooper() == Looper.getMainLooper()) return false
        var success = false
        onUi {
            val device = manager.getInputDevice(deviceId)
            if (device != null && accepting && !closed.get() && view.isAttachedToWindow &&
                view.isShown && view.hasWindowFocus() && view.requestFocus()) {
                val mouse = mouse(device) && (device.vendorId to device.productId) !in usbOwned
                if (mouse && !view.hasPointerCapture()) view.requestPointerCapture()
                success = view.hasFocus() && (!mouse || view.hasPointerCapture())
                if (success) started.add(deviceId)
            }
            if (success) {
                if (pendingStarts.remove(deviceId)) android.util.Log.d("HamsterInput", "Input capture ready: ${device?.name}")
            } else if (pendingStarts.add(deviceId)) {
                android.util.Log.d("HamsterInput", "Input capture pending: ${device?.name}, windowFocus=${view.hasWindowFocus()}, viewFocus=${view.hasFocus()}, pointerCapture=${view.hasPointerCapture()}")
            }
        }
        return success
    }
    fun descriptor(deviceId: Int): String = manager.getInputDevice(deviceId)?.descriptor
        ?: error("Android input device detached")
    fun stop(deviceId: Int): Boolean {
        onUi {
            started.remove(deviceId); heldButtons.remove(deviceId)
            scrollX.remove(deviceId); scrollY.remove(deviceId)
            if (started.none { manager.getInputDevice(it)?.let(::mouse) == true }) view.releasePointerCapture()
        }
        return true
    }
    fun onKey(event: KeyEvent): Boolean {
        if (event.device?.let { it.vendorId to it.productId } in usbOwned) return false
        val back = event.keyCode == KeyEvent.KEYCODE_BACK
        if (back && (!isPhysicalKeyboard(event) || !backMappingEnabled)) return false
        // Back retains a distinct keyCode source; only explicit application mappings choose a HID target.
        val scanCode = if (back) 0 else if (event.keyCode == KeyEvent.KEYCODE_ESCAPE) 1 else event.scanCode
        if (!accepting || !view.hasWindowFocus() || !view.hasFocus() || !view.isShown ||
            !started.contains(event.deviceId) || scanCode !in 0..65535 || (scanCode == 0 && event.keyCode <= 0)) return false
        if (event.action != KeyEvent.ACTION_DOWN && event.action != KeyEvent.ACTION_UP) return false
        if (event.repeatCount > 0) return true
        return emit(JSONObject().put("type", "key").put("os_id", event.deviceId)
            .put("scan_code", scanCode).put("key_code", event.keyCode).put("pressed", event.action == KeyEvent.ACTION_DOWN))
    }
    private fun send(id: Int, name: String, fields: JSONObject): Boolean =
        emit(JSONObject().put("type", "input").put("os_id", id).put("event", JSONObject().put(name, fields)))
    private fun pad(id: Int, name: String, fields: JSONObject): Boolean =
        send(id, "Touchpad", JSONObject().put("device", 0).put("event", JSONObject().put(name, fields)))
    private fun normalized(value: Float, minimum: Float, maximum: Float): Int =
        if (!value.isFinite() || maximum <= minimum) 0 else (((value - minimum) / (maximum - minimum)).coerceIn(0f, 1f) * 65535f).toInt()
    fun onMotion(event: MotionEvent): Boolean {
        val id = event.deviceId
        if (event.device?.let { it.vendorId to it.productId } in usbOwned) return false
        if (!accepting || !view.hasFocus() || !started.contains(id)) return false
        val touchpad = event.isFromSource(InputDevice.SOURCE_TOUCHPAD)
        val mouse = event.isFromSource(InputDevice.SOURCE_MOUSE) || event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)
        if (mouse && !touchpad) {
            if (!view.hasPointerCapture()) {
                if (!pointerSuspended) { contacts.clear(); emit(JSONObject().put("type", "focus_lost")) }
                pointerSuspended = true
                if (event.actionMasked == MotionEvent.ACTION_BUTTON_PRESS) view.requestPointerCapture()
                return false
            }
            pointerSuspended = false
            val dx = if (event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)) event.x else event.getAxisValue(MotionEvent.AXIS_RELATIVE_X)
            val dy = if (event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)) event.y else event.getAxisValue(MotionEvent.AXIS_RELATIVE_Y)
            if (dx.isFinite() && dy.isFinite() && (dx != 0f || dy != 0f)) send(id, "MouseMove", JSONObject().put("dx", dx.toInt()).put("dy", dy.toInt()))
        }
        if (mouse || touchpad) {
            val old = heldButtons[id] ?: 0
            val buttons = event.buttonState
            listOf(MotionEvent.BUTTON_PRIMARY, MotionEvent.BUTTON_SECONDARY, MotionEvent.BUTTON_TERTIARY, MotionEvent.BUTTON_BACK, MotionEvent.BUTTON_FORWARD).forEachIndexed { index, mask ->
                if ((old xor buttons) and mask != 0) {
                    val fields = JSONObject().put("button", index).put("pressed", buttons and mask != 0)
                    if (touchpad) pad(id, "Button", fields) else send(id, "MouseButton", fields)
                }
            }
            heldButtons[id] = buttons
            if (event.actionMasked == MotionEvent.ACTION_SCROLL) {
                val x = (scrollX[id] ?: 0f) + event.getAxisValue(MotionEvent.AXIS_HSCROLL)
                val y = (scrollY[id] ?: 0f) + event.getAxisValue(MotionEvent.AXIS_VSCROLL)
                if (!x.isFinite() || !y.isFinite()) return false
                val horizontal = x.toInt().coerceIn(-32768, 32767); val vertical = y.toInt().coerceIn(-32768, 32767)
                scrollX[id] = x - horizontal; scrollY[id] = y - vertical
                if (horizontal != 0 || vertical != 0) {
                    val fields = JSONObject().put("horizontal", horizontal).put("vertical", vertical)
                    if (touchpad) pad(id, "Scroll", fields) else send(id, "MouseWheel", fields)
                }
                return true
            }
        }
        if (!touchpad && !event.isFromSource(InputDevice.SOURCE_TOUCHSCREEN)) return mouse
        if (event.pointerCount > 16) { emit(JSONObject().put("type", "fault")); return false }
        val action = event.actionMasked
        if (action !in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP, MotionEvent.ACTION_CANCEL)) return false
        val contacts = JSONArray()
        val active = this.contacts.getOrPut(id) { mutableSetOf() }
        for (index in 0 until event.pointerCount) {
            if (action != MotionEvent.ACTION_MOVE && action != MotionEvent.ACTION_CANCEL && index != event.actionIndex) continue
            val phase = when (action) { MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> "Down"; MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> "Up"; MotionEvent.ACTION_CANCEL -> "Cancel"; else -> "Move" }
            val pointer = event.getPointerId(index)
            val tracked = when (phase) { "Down" -> active.add(pointer); "Move" -> pointer in active; else -> active.remove(pointer) }
            if (!tracked) continue
            val device = event.device
            val rx = device?.getMotionRange(MotionEvent.AXIS_X, event.source)
            val ry = device?.getMotionRange(MotionEvent.AXIS_Y, event.source)
            // Touchscreen View coordinates are local; touchpad axes retain device ranges.
            val x = if (touchpad && rx != null) normalized(event.getX(index), rx.min, rx.max) else normalized(event.getX(index), 0f, view.width.toFloat())
            val y = if (touchpad && ry != null) normalized(event.getY(index), ry.min, ry.max) else normalized(event.getY(index), 0f, view.height.toFloat())
            contacts.put(JSONObject().put("id", event.getPointerId(index)).put("phase", phase).put("x", x).put("y", y).put("pressure", normalized(event.getPressure(index), 0f, 1f)))
        }
        if (contacts.length() == 0) return false
        if (touchpad) return send(id, "Touchpad", JSONObject().put("device", 0).put("event", JSONObject().put("Contacts", contacts)))
        return send(id, "Touchscreen", JSONObject().put("device", 0).put("contacts", contacts))
    }
    /** Host calls UsbManager.requestPermission itself; this method never opens a dialog. */
    fun openUsbFd(name: String): Int {
        val usb = context.getSystemService(UsbManager::class.java)
        val device = usb.deviceList[name] ?: return -1
        if (!usb.hasPermission(device)) return -1
        val connection = usb.openDevice(device) ?: return -1
        return try { ParcelFileDescriptor.fromFd(connection.fileDescriptor).use { it.detachFd() } }
        finally { connection.close() }
    }
    private fun onUi(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) { block(); return }
        val done = CountDownLatch(1)
        val cancelled = AtomicBoolean(false)
        main.post { try { if (!cancelled.get()) block() } finally { done.countDown() } }
        if (!done.await(3, TimeUnit.SECONDS)) { cancelled.set(true); error("Android UI thread unavailable") }
    }
    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        onUi {
            manager.unregisterInputDeviceListener(this)
            started.clear(); pendingStarts.clear(); knownDevices.clear(); contacts.clear(); heldButtons.clear(); scrollX.clear(); scrollY.clear()
            if (active?.get() === this) {
                view.releasePointerCapture()
                view.setOnKeyListener(null); view.setOnTouchListener(null)
                view.setOnGenericMotionListener(null); view.setOnCapturedPointerListener(null)
                if (view.onFocusChangeListener === focus) view.onFocusChangeListener = null
                active = null
            }
        }
    }
    companion object {
        // Accessed only on the main looper by the capture view, Activity and accessibility service.
        private var active: java.lang.ref.WeakReference<InputBridge>? = null
        @Volatile private var usbOwned = emptySet<Pair<Int, Int>>()
        fun usbOwnership(devices: Set<Pair<Int, Int>>) {
            if (usbOwned == devices) return
            usbOwned = devices
            Handler(Looper.getMainLooper()).post {
                active?.get()?.let { bridge ->
                    bridge.contacts.clear()
                    bridge.emit(JSONObject().put("type", "focus_lost"))
                    val mouse = bridge.started.any { id -> bridge.manager.getInputDevice(id)?.let {
                        bridge.mouse(it) && (it.vendorId to it.productId) !in usbOwned
                    } == true }
                    if (mouse && bridge.accepting && bridge.view.hasFocus()) bridge.view.requestPointerCapture()
                    else bridge.view.releasePointerCapture()
                }
            }
        }
        private var keyboardCapture: ((KeyEvent) -> Boolean)? = null
        /** Scoped local key binding capture. The callback must check its own foreground window focus. */
        fun captureKeyboard(listener: (KeyEvent) -> Boolean): AutoCloseable {
            check(Looper.myLooper() == Looper.getMainLooper())
            check(keyboardCapture == null) { "A keyboard binding capture is already active" }
            keyboardCapture = listener
            return AutoCloseable { if (keyboardCapture === listener) keyboardCapture = null }
        }
        fun dispatchCapturedKeyEvent(event: KeyEvent): Boolean =
            isPhysicalKeyboard(event) && keyboardCapture?.invoke(event) == true
        private fun isPhysicalKeyboard(event: KeyEvent): Boolean = event.device?.let {
            !it.isVirtual && it.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC
        } == true
        @Volatile var backMappingEnabled: Boolean = false
        fun dispatchKeyboardEvent(event: KeyEvent): Boolean =
            isPhysicalKeyboard(event) && active?.get()?.onKey(event) == true
        fun suspendCapture(view: View) {
            active?.get()?.takeIf { it.view === view }?.let {
                it.accepting = false
                it.contacts.clear()
                it.emit(JSONObject().put("type", "focus_lost"))
            }
        }
        fun releaseKeyboardState() {
            active?.get()?.takeIf { it.accepting }?.let { it.contacts.clear(); it.emit(JSONObject().put("type", "focus_lost")) }
        }
        @JvmStatic external fun nativeEvent(token: Long, event: String): Boolean
    }
}
