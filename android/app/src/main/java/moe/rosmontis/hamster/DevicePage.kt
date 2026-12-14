package moe.rosmontis.hamster

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Usb
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

@Composable
fun DevicePage(devices: List<DeviceProfile>, model: HamsterViewModel, modifier: Modifier = Modifier) {
    if (devices.isEmpty()) {
        EmptyPage(Icons.Default.Usb, "暂无 USB 外设", modifier)
        return
    }
    LazyColumn(modifier, contentPadding = PaddingValues(bottom = 100.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        items(devices, key = { it.descriptor }) { device ->
            Card(Modifier.fillMaxWidth(),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                ListItem(
                    headlineContent = { Text(device.name) },
                    supportingContent = {
                        Text(device.kinds.joinToString(" / ") + if (device.pending) " · 等待授权" else "")
                    },
                    leadingContent = { Icon(Icons.Default.Usb, null, tint = MaterialTheme.colorScheme.primary) },
                    trailingContent = {
                        Switch(checked = device.enabled, onCheckedChange = { model.setDeviceEnabled(device, it) },
                            enabled = !device.pending,
                            modifier = Modifier.semantics { contentDescription = "${device.name} USB 访问" })
                    },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent))
            }
        }
    }
}
