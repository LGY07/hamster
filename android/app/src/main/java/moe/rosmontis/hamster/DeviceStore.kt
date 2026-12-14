package moe.rosmontis.hamster

import android.content.Context
import dev.hamster.input.UsbHostStatus
import dev.hamster.input.UsbPeripheral
import dev.hamster.input.UsbPeripheralManager

typealias DeviceProfile = UsbPeripheral

class DeviceStore(context: Context, hostChanged: (UsbHostStatus) -> Unit = {},
    changed: (List<DeviceProfile>) -> Unit) : AutoCloseable {
    val usb = UsbPeripheralManager(context, hostChanged, changed)
    fun refresh() = usb.refresh()
    fun setEnabled(profile: DeviceProfile, enabled: Boolean) = usb.setEnabled(profile.descriptor, enabled)
    override fun close() = usb.close()
}
