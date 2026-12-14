package moe.rosmontis.hamster

import android.os.Build
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

@Composable
internal fun OverviewPage(state: AppState,
    openInstances: () -> Unit, openPeripherals: () -> Unit) {
    val enabled = state.devices.count { it.enabled }
    val online = state.devices.size
    LazyColumn(Modifier.widthIn(max = 720.dp).fillMaxSize(), contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OverviewCount("实例", state.instances.size.toString(), "已保存", Icons.Default.Dns,
                    openInstances, Modifier.weight(1f))
                OverviewCount("USB 外设", enabled.toString(), "已选择 · $online 已连接", Icons.Default.Usb,
                    openPeripherals, Modifier.weight(1f))
            }
        }
        item {
            OverviewLabel("本机信息")
            Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                OverviewInfo(Icons.Default.PhoneAndroid, "设备", "${Build.MANUFACTURER} ${Build.MODEL}")
                OverviewInfo(Icons.Default.Android, "系统", "Android ${Build.VERSION.RELEASE} · API ${Build.VERSION.SDK_INT}")
                OverviewInfo(Icons.Default.Usb, "USB OTG", state.usbHost?.let { host ->
                    when {
                        !host.supported -> "不支持 USB Host"
                        host.connectedDevices > 0 -> "可用 · 已检测到 ${host.connectedDevices} 个 USB 设备"
                        else -> "支持 USB Host · 未检测到设备"
                    }
                } ?: "正在查询…")
                OverviewInfo(Icons.Default.Info, "应用版本", BuildConfig.VERSION_NAME)
            }
        }
        item {
            OverviewLabel("串流能力")
            Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                OverviewInfo(Icons.Default.Movie, "HEVC", state.decoders.hevc)
                OverviewInfo(Icons.Default.Movie, "AV1", state.decoders.av1)
                OverviewInfo(Icons.Default.Movie, "PyroWave", state.decoders.pyroWave)
                OverviewInfo(Icons.Default.MusicNote, "Opus", "libopus · 48 kHz · 单声道 / 立体声")
                OverviewInfo(Icons.Default.MusicNote, "PCM S16LE", "无损未压缩 · 48 kHz · 单声道 / 立体声")
                OverviewInfo(Icons.Default.Lock, "传输加密", "ChaCha20-Poly1305")
            }
        }
    }
}

@Composable
private fun OverviewCount(title: String, count: String, detail: String, icon: ImageVector, onClick: () -> Unit, modifier: Modifier) {
    Card(onClick = onClick, modifier = modifier,
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
        Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Text(title, style = MaterialTheme.typography.labelLarge)
                Icon(icon, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.primary)
            }
            Text(count, style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.SemiBold)
            Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun OverviewLabel(text: String) {
    Text(text, Modifier.padding(start = 4.dp, top = 8.dp, bottom = 12.dp),
        style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
}

@Composable
private fun OverviewInfo(icon: ImageVector, title: String, value: String) {
    ListItem(headlineContent = { Text(title) }, supportingContent = { Text(value) },
        leadingContent = { Icon(icon, null, tint = MaterialTheme.colorScheme.onSurfaceVariant) },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent))
}