package moe.rosmontis.hamster

import android.view.KeyEvent
import android.view.Window
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import dev.hamster.input.InputBridge

@Composable
fun KeyboardMappingPage(state: AppState, model: HamsterViewModel, modifier: Modifier = Modifier) {
    var modifiedOnly by rememberSaveable { mutableStateOf(false) }
    var editing by remember { mutableStateOf<KeyboardKey?>(null) }
    var target by remember { mutableIntStateOf(41) }
    var captureSource by remember { mutableStateOf(false) }
    var captureTarget by remember { mutableStateOf(false) }
    var confirmReset by remember { mutableStateOf(false) }
    fun edit(key: KeyboardKey) {
        target = state.keyboardMappings[key.usage] ?: key.usage.takeIf { it > 0 } ?: 41
        editing = key
    }
    val keys = KeyboardKeys.all + (state.keyboardMappings.keys + KeyboardKeys.BACK_SOURCE).filter { it < 0 }.distinct().sortedDescending().map(KeyboardKeys::customKey)
    val matches = keys.filter { key ->
        !modifiedOnly || (state.keyboardMappings[key.usage] ?: key.usage) != key.usage
    }
    Column(modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = { captureSource = true }, modifier = Modifier.weight(1f)) {
                Icon(Icons.Default.Keyboard, null); Spacer(Modifier.width(8.dp)); Text("捕获源按键")
            }
            TextButton(onClick = { confirmReset = true }, enabled = state.keyboardMappings != KeyboardMappingStore.defaults) { Text("全部恢复默认") }
        }
        FilterChip(selected = modifiedOnly, onClick = { modifiedOnly = !modifiedOnly },
            label = { Text("仅显示已修改") },
            leadingIcon = { Icon(if (modifiedOnly) Icons.Default.Check else Icons.Default.FilterList, null) })
        LazyColumn(Modifier.weight(1f), contentPadding = PaddingValues(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp)) {
            if (matches.isEmpty()) item { Text("暂无已修改的按键", Modifier.padding(16.dp)) }
            matches.groupBy { it.group }.forEach { (group, keys) ->
                item(key = "group-$group") {
                    Text(group, Modifier.padding(top = 12.dp, bottom = 4.dp),
                        style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                }
                items(keys, key = { it.usage }) { key ->
                    val mapped = state.keyboardMappings[key.usage] ?: key.usage
                    Card(onClick = { edit(key) }, modifier = Modifier.fillMaxWidth(),
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                        ListItem(headlineContent = { Text(if (key.usage == KeyboardKeys.BACK_SOURCE) "物理键盘 Back（返回）" else key.label) },
                            supportingContent = { Text(if (key.usage == KeyboardKeys.BACK_SOURCE) "可修改或移除；移除后执行本地返回" else if (mapped == key.usage) "原始键位" else "已映射") },
                            trailingContent = {
                                Text(KeyboardKeys.byUsage[mapped]?.label ?: "本地返回",
                                    color = if (mapped == key.usage) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary)
                            }, colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                    }
                }
            }
        }
    }
    editing?.let { source ->
        KeyTargetDialog(source, target, { target = it }, { captureTarget = true }, { editing = null },
            remove = { if (model.deleteKeyboardMapping(source.usage)) editing = null }) {
            if (model.setKeyboardMapping(source.usage, target)) editing = null
        }
    }
    if (captureSource || captureTarget) {
        KeyCaptureDialog(if (captureSource) "捕获源按键" else "捕获目标按键", allowCustom = captureSource,
            onDismiss = { captureSource = false; captureTarget = false }) { usage ->
            if (captureSource) edit(usage) else target = usage.usage
            captureSource = false; captureTarget = false
        }
    }
    if (confirmReset) AlertDialog(onDismissRequest = { confirmReset = false },
        title = { Text("恢复默认映射？") }, text = { Text("恢复默认配置，包括物理 Back → Escape；其他自定义映射将被删除。") },
        confirmButton = { TextButton(onClick = { if (model.resetKeyboardMappings()) confirmReset = false }) { Text("恢复默认") } },
        dismissButton = { TextButton(onClick = { confirmReset = false }) { Text("取消") } })
}

@Composable
private fun KeyTargetDialog(source: KeyboardKey, target: Int, select: (Int) -> Unit,
    capture: () -> Unit, dismiss: () -> Unit, remove: () -> Unit, save: () -> Unit) {
    Dialog(onDismissRequest = dismiss) {
        Surface(shape = MaterialTheme.shapes.extraLarge, tonalElevation = 6.dp) {
            Column(Modifier.fillMaxWidth().heightIn(max = 640.dp).padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("${source.label} 映射为", style = MaterialTheme.typography.titleLarge)
                OutlinedButton(onClick = capture, modifier = Modifier.fillMaxWidth()) {
                    Icon(Icons.Default.Keyboard, null); Spacer(Modifier.width(8.dp)); Text("通过键盘捕获目标键")
                }
                LazyColumn(Modifier.weight(1f, fill = false)) {
                    KeyboardKeys.all.groupBy { it.group }.forEach { (group, keys) ->
                            item(key = "group-$group") {
                                Text(group, Modifier.padding(vertical = 8.dp), style = MaterialTheme.typography.labelLarge,
                                    color = MaterialTheme.colorScheme.primary)
                            }
                            items(keys, key = { it.usage }) { key ->
                                Surface(onClick = { select(key.usage) }, color = Color.Transparent) {
                                    ListItem(headlineContent = { Text(key.label) },
                                        leadingContent = { RadioButton(selected = target == key.usage, onClick = null) },
                                        colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                                }
                            }
                        }
                }
                Text("当前目标：${KeyboardKeys.byUsage.getValue(target).label}", style = MaterialTheme.typography.bodyMedium)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    if (source.usage < 0) TextButton(onClick = remove) { Text("删除") }
                    else TextButton(onClick = { select(source.usage) }) { Text("默认") }
                    TextButton(onClick = dismiss) { Text("取消") }
                    TextButton(onClick = save) { Text("保存") }
                }
            }
        }
    }
}

@Composable
private fun KeyCaptureDialog(title: String, allowCustom: Boolean, onDismiss: () -> Unit, captured: (KeyboardKey) -> Unit) {
    var error by remember { mutableStateOf<String?>(null) }
    var pressed by remember { mutableStateOf<Pair<Int, Int>?>(null) }
    val currentCaptured by rememberUpdatedState(captured)
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(dismissOnBackPress = false)) {
        val view = LocalView.current
        val window = (view.parent as DialogWindowProvider).window
        DisposableEffect(window, view) {
            val listener: (KeyEvent) -> Boolean = listener@ { event ->
                if (!view.hasWindowFocus() || !view.isShown) return@listener false
                if (event.action != KeyEvent.ACTION_DOWN && event.action != KeyEvent.ACTION_UP) return@listener false
                val identity = event.deviceId to if (event.scanCode > 0) event.scanCode else -event.keyCode
                if (event.action == KeyEvent.ACTION_DOWN) {
                    if (pressed == null) pressed = identity
                } else if (pressed == identity) {
                    pressed = null
                    val usage = if (allowCustom) KeyboardKeys.capturedSource(event)
                        else KeyboardKeys.capturedUsage(event)?.let(KeyboardKeys.byUsage::getValue)
                    if (usage == null) error = if (allowCustom) "未识别到按键，请重新捕获"
                        else "此按键可作为自定义源按键，请从列表选择目标键"
                    else currentCaptured(usage)
                }
                true
            }
            val capture = InputBridge.captureKeyboard(listener)
            val original = window.callback
            val callback = object : Window.Callback by original {
                override fun dispatchKeyEvent(event: KeyEvent): Boolean =
                    InputBridge.dispatchCapturedKeyEvent(event) || original.dispatchKeyEvent(event)
            }
            window.callback = callback
            onDispose {
                capture.close()
                if (window.callback === callback) window.callback = original
            }
        }
        Surface(shape = MaterialTheme.shapes.extraLarge, tonalElevation = 6.dp) {
            Column(Modifier.fillMaxWidth().padding(24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Text(title, style = MaterialTheme.typography.titleLarge)
                Text("请按下并松开一个物理键盘按键。")
                Text("系统拦截的按键需先开启无障碍键盘捕获。", style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                TextButton(onClick = onDismiss, modifier = Modifier.fillMaxWidth()) { Text("取消，返回列表选择") }
            }
        }
    }
}
