package dev.hamster.input

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.hardware.input.InputManager
import android.os.Handler
import android.os.Looper
import android.view.InputDevice
import androidx.core.content.ContextCompat

data class UsbHostStatus(val supported: Boolean, val connectedDevices: Int)

data class UsbPeripheral(
    val descriptor: String, val name: String, val kinds: List<String>,
    val enabled: Boolean = false, val pending: Boolean = false,
)

/** Enumerates physical USB peripherals; selections and permissions belong to this attachment. */
class UsbPeripheralManager(context: Context,
    private val hostChanged: (UsbHostStatus) -> Unit = {},
    private val changed: (List<UsbPeripheral>) -> Unit) : AutoCloseable {
    private val context = context.applicationContext
    private val manager = context.getSystemService(UsbManager::class.java)
    private val inputManager = context.getSystemService(InputManager::class.java)
    private val inputListener = object : InputManager.InputDeviceListener {
        override fun onInputDeviceAdded(deviceId: Int) = refresh()
        override fun onInputDeviceChanged(deviceId: Int) = refresh()
        override fun onInputDeviceRemoved(deviceId: Int) = refresh()
    }
    private val selected = mutableSetOf<String>()
    private val pending = mutableMapOf<String, UsbDevice>()
    private val devices = mutableMapOf<String, UsbDevice>()

    private data class SessionSelection(val device: UsbDevice, val lease: Long)
    private var nextLease = 1L
    private val leases = mutableMapOf<String, Long>()
    @Volatile private var sessionSelection = emptyList<SessionSelection>()
    private val ownershipLock = Any()
    private val owned = mutableMapOf<Pair<String, Long>, UsbDevice>()

    @androidx.annotation.Keep fun sessionDevices(): String = org.json.JSONArray().apply {
        sessionSelection.forEach { selection ->
            put(org.json.JSONObject().put("name", selection.device.deviceName).put("lease", selection.lease)
                .put("interfaces", org.json.JSONArray((0 until selection.device.interfaceCount)
                    .map { selection.device.getInterface(it).id }.distinct())))
        }
    }.toString()

    /** Returns a duplicated authorized FD after suppressing this device's parsed input. */
    @androidx.annotation.Keep fun openSessionDevice(name: String, lease: Long): Int {
        val selection = sessionSelection.firstOrNull { it.device.deviceName == name && it.lease == lease } ?: return -1
        if (!manager.hasPermission(selection.device)) return -1
        synchronized(ownershipLock) {
            if (owned.containsKey(name to lease)) return -1
            owned[name to lease] = selection.device
            publishOwnership()
        }
        try {
            val connection = manager.openDevice(selection.device) ?: run { releaseSessionDevice(name, lease); return -1 }
            // Native DriverLease detaches/restores kernel drivers on this FD.
            return try { android.os.ParcelFileDescriptor.fromFd(connection.fileDescriptor).use { it.detachFd() } }
            finally { connection.close() }
        } catch (error: Exception) {
            releaseSessionDevice(name, lease)
            return -1
        }
    }
    @androidx.annotation.Keep fun releaseSessionDevice(name: String, lease: Long) {
        synchronized(ownershipLock) { owned.remove(name to lease); publishOwnership() }
    }
    private fun publishOwnership() {
        InputBridge.usbOwnership(owned.values.map { it.vendorId to it.productId }.toSet())
    }

    private val permissionAction = "${context.packageName}.USB_PERMISSION"
    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            @Suppress("DEPRECATION")
            val device = intent.getParcelableExtra<UsbDevice>(UsbManager.EXTRA_DEVICE)
            when (intent.action) {
                permissionAction -> if (device != null) {
                    val expected = pending[device.deviceName]
                    if (expected != null && expected == device) {
                        pending.remove(device.deviceName)
                        if (manager.hasPermission(device) && manager.deviceList[device.deviceName] == device) {
                            selected.add(device.deviceName)
                        }
                    }
                }
                UsbManager.ACTION_USB_DEVICE_DETACHED -> device?.let {
                    selected.remove(it.deviceName); pending.remove(it.deviceName)
                }
            }
            refresh()
        }
    }
    init {
        val filter = IntentFilter(permissionAction).apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
        }
        ContextCompat.registerReceiver(this.context, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
        inputManager.registerInputDeviceListener(inputListener, Handler(Looper.getMainLooper()))
        refresh()
    }
    fun refresh() {
        val inputs = inputManager.inputDeviceIds.asSequence().mapNotNull(inputManager::getInputDevice).toList()
        val attached = manager.deviceList.values
        hostChanged(UsbHostStatus(context.packageManager.hasSystemFeature(PackageManager.FEATURE_USB_HOST), attached.size))
        // Detaching a selected device's kernel driver changes InputManager's
        // classification. Keep our physical attachment selected until it really
        // disappears or the user deselects it; otherwise refresh revokes the
        // native lease immediately after taking ownership.
        val ownedNames = synchronized(ownershipLock) { owned.keys.map { it.first }.toSet() }
        val online = attached.filter {
            (it.deviceName in selected && it.deviceName in ownedNames) || isExtraPeripheral(it, inputs)
        }.associateBy { it.deviceName }
        selected.retainAll(online.keys)
        pending.keys.retainAll(online.keys)
        devices.clear(); devices.putAll(online)
        val authorized = online.values.filter { it.deviceName in selected && manager.hasPermission(it) }
        leases.keys.retainAll(authorized.map { it.deviceName }.toSet())
        sessionSelection = authorized.map { SessionSelection(it, leases.getOrPut(it.deviceName) { nextLease++ }) }
        changed(online.values.map { device ->
            UsbPeripheral(device.deviceName,
                device.productName?.takeIf { it.isNotBlank() } ?: "USB %04X:%04X".format(device.vendorId, device.productId),
                listOf("USB %04X:%04X".format(device.vendorId, device.productId)),
                enabled = device.deviceName in selected && manager.hasPermission(device),
                pending = device.deviceName in pending)
        }.sortedWith(compareBy<UsbPeripheral> { it.name }.thenBy { it.descriptor }))
    }
    fun setEnabled(descriptor: String, enabled: Boolean) {
        val device = devices[descriptor] ?: return
        if (!enabled) {
            selected.remove(descriptor); pending.remove(descriptor)
        } else if (manager.hasPermission(device)) {
            selected.add(descriptor)
        } else if (descriptor !in pending) {
            pending[descriptor] = device
            // USB permission results need a mutable intent so Android can add result extras.
            val intent = PendingIntent.getBroadcast(context, device.deviceId,
                Intent(permissionAction).setPackage(context.packageName),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE)
            try { manager.requestPermission(device, intent) }
            catch (error: Exception) { pending.remove(descriptor); refresh(); throw error }
        }
        refresh()
    }
    override fun close() {
        context.unregisterReceiver(receiver)
        inputManager.unregisterInputDeviceListener(inputListener)
        selected.clear(); pending.clear(); devices.clear(); leases.clear(); sessionSelection = emptyList()
    }
    companion object {
        /** Boot keyboards/mice use Android Input; retain non-boot HID and vendor interfaces (e.g. gamepads). */
        fun isExtraPeripheral(device: UsbDevice, inputs: List<InputDevice> = emptyList()): Boolean {
            // InputDevice is only used to classify USB candidates, never as the page's device source.
            val matching = inputs.filter {
                !it.isVirtual && it.vendorId == device.vendorId && it.productId == device.productId
            }
            if (matching.any { it.supportsSource(InputDevice.SOURCE_GAMEPAD) ||
                    it.supportsSource(InputDevice.SOURCE_JOYSTICK) }) return true
            if (matching.any { input -> listOf(InputDevice.SOURCE_KEYBOARD, InputDevice.SOURCE_MOUSE,
                    InputDevice.SOURCE_TOUCHPAD, InputDevice.SOURCE_TOUCHSCREEN).any(input::supportsSource) }) return false
            return if (device.interfaceCount == 0) device.deviceClass != UsbConstants.USB_CLASS_HUB
            else (0 until device.interfaceCount).any { index ->
                val face = device.getInterface(index)
                face.interfaceClass != UsbConstants.USB_CLASS_HUB &&
                    !(face.interfaceClass == UsbConstants.USB_CLASS_HID &&
                        face.interfaceSubclass == 1 && face.interfaceProtocol in 1..2)
            }
        }
    }
}
