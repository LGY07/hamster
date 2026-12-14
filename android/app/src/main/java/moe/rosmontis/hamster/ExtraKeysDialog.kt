package moe.rosmontis.hamster

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties

/** Selection stays local until Send; every transmitted chord is released in reverse order. */
@Composable
internal fun ExtraKeysDialog(enabled: Boolean, send: (List<Int>) -> Unit, dismiss: () -> Unit) {
    var combinationMode by remember { mutableStateOf(false) }
    var selected by remember { mutableStateOf(emptyList<Int>()) }
    fun press(usage: Int) {
        if (!enabled) return
        if (combinationMode) selected = if (usage in selected) selected - usage else selected + usage
        else send(listOf(usage))
    }
    Dialog(onDismissRequest = dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.padding(16.dp).widthIn(max = 640.dp).fillMaxWidth(),
            shape = MaterialTheme.shapes.extraLarge, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
            Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("扩展按键", Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                    IconButton(onClick = dismiss) { Icon(Icons.Default.Close, "关闭扩展按键") }
                }
                Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text("组合键", Modifier.weight(1f), style = MaterialTheme.typography.labelLarge)
                        Switch(checked = combinationMode, enabled = enabled, onCheckedChange = {
                            combinationMode = it
                            selected = emptyList()
                        })
                    }
                    Text(if (combinationMode) "点击选择按键，再点发送；再次点击可取消选择。" else "点击即发送，Ctrl、Alt 等按键也可单独发送。",
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    ExtraKeyGroup("修饰键", listOf("Ctrl" to 224, "Alt" to 226, "Shift" to 225, "Win" to 227), enabled, selected, ::press)
                    ExtraKeyGroup("常用", listOf("Esc" to 41, "Tab" to 43, "Caps Lock" to 57, "Backspace" to 42,
                        "Insert" to 73, "Delete" to 76, "Enter" to 40, "菜单" to 101), enabled, selected, ::press)
                    ExtraKeyGroup("导航", listOf("Home" to 74, "End" to 77, "Page Up" to 75, "Page Down" to 78), enabled, selected, ::press)
                    Text("方向", style = MaterialTheme.typography.labelLarge)
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Spacer(Modifier.weight(1f))
                        ExtraKeyButton("↑", 82, enabled, selected, ::press, Modifier.weight(1f))
                        Spacer(Modifier.weight(1f))
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        listOf("←" to 80, "↓" to 81, "→" to 79).forEach { (label, usage) ->
                            ExtraKeyButton(label, usage, enabled, selected, ::press, Modifier.weight(1f))
                        }
                    }
                    ExtraKeyGroup("功能键", (1..12).map { "F$it" to (57 + it) }, enabled, selected, ::press)
                    ExtraKeyGroup("系统", listOf("Print Screen" to 70, "Scroll Lock" to 71, "Pause" to 72), enabled, selected, ::press)
                }
                if (combinationMode) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Text("已选 ${selected.size} 个按键", Modifier.weight(1f), style = MaterialTheme.typography.bodySmall)
                        TextButton({ selected = emptyList() }, enabled = selected.isNotEmpty()) { Text("清空") }
                        Button(onClick = {
                            // Modifiers go down first regardless of selection order.
                            send(selected.filter { it in 224..231 } + selected.filter { it !in 224..231 })
                            selected = emptyList()
                        }, enabled = enabled && selected.isNotEmpty()) { Text("发送") }
                    }
                }
            }
        }
    }
}

@Composable
private fun ExtraKeyGroup(title: String, keys: List<Pair<String, Int>>, enabled: Boolean,
    selected: List<Int>, press: (Int) -> Unit) {
    Text(title, style = MaterialTheme.typography.labelLarge)
    keys.chunked(4).forEach { row ->
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            row.forEach { (label, usage) ->
                ExtraKeyButton(label, usage, enabled, selected, press, Modifier.weight(1f))
            }
            repeat(4 - row.size) { Spacer(Modifier.weight(1f)) }
        }
    }
}

@Composable
private fun ExtraKeyButton(label: String, usage: Int, enabled: Boolean, selected: List<Int>,
    press: (Int) -> Unit, modifier: Modifier) {
    val picked = usage in selected
    OutlinedButton({ press(usage) }, modifier.semantics { this.selected = picked }, enabled = enabled,
        colors = ButtonDefaults.outlinedButtonColors(
            containerColor = if (picked) MaterialTheme.colorScheme.primaryContainer else androidx.compose.ui.graphics.Color.Transparent,
            contentColor = if (picked) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.primary),
        contentPadding = PaddingValues(horizontal = 4.dp, vertical = 8.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium)
    }
}
