package moe.rosmontis.hamster

import android.content.Context
import android.view.KeyEvent
import org.json.JSONObject

data class KeyboardKey(val usage: Int, val label: String, val group: String)

object KeyboardKeys {
    const val BACK_SOURCE = -(65536 + KeyEvent.KEYCODE_BACK)
    val all: List<KeyboardKey> = buildList {
        fun key(usage: Int, label: String, group: String) { add(KeyboardKey(usage, label, group)) }
        listOf(41 to "Escape", 40 to "Enter", 42 to "Backspace", 43 to "Tab", 44 to "Space",
            57 to "Caps Lock", 76 to "Delete").forEach { (usage, name) -> key(usage, name, "常用控制键") }
        listOf("左 Ctrl", "左 Shift", "左 Alt", "左 Win / Meta", "右 Ctrl", "右 Shift", "右 Alt", "右 Win / Meta")
            .forEachIndexed { index, name -> key(224 + index, name, "修饰键") }
        listOf(82 to "↑ 上", 81 to "↓ 下", 80 to "← 左", 79 to "→ 右", 73 to "Insert",
            74 to "Home", 77 to "End", 75 to "Page Up", 78 to "Page Down")
            .forEach { (usage, name) -> key(usage, name, "方向与导航") }
        ('A'..'Z').forEachIndexed { index, letter -> key(4 + index, letter.toString(), "字母") }
        (1..9).forEach { number -> key(29 + number, number.toString(), "数字") }
        key(39, "0", "数字")
        listOf(45 to "- / _", 46 to "= / +", 47 to "[ / {", 48 to "] / }", 49 to "\\ / |",
            51 to "; / :", 52 to "' / \"", 53 to "` / ~", 54 to ", / <", 55 to ". / >", 56 to "/ / ?")
            .forEach { (usage, name) -> key(usage, name, "符号") }
        (1..24).forEach { number -> key(if (number <= 12) 57 + number else 91 + number, "F$number", "功能键") }
        key(83, "Num Lock", "数字小键盘")
        listOf(84 to "小键盘 /", 85 to "小键盘 *", 86 to "小键盘 -", 87 to "小键盘 +", 88 to "小键盘 Enter")
            .forEach { (usage, name) -> key(usage, name, "数字小键盘") }
        (1..9).forEach { number -> key(88 + number, "小键盘 $number", "数字小键盘") }
        key(98, "小键盘 0", "数字小键盘"); key(99, "小键盘 .", "数字小键盘")
        listOf(70 to "Print Screen", 71 to "Scroll Lock", 72 to "Pause", 100 to "ISO 额外键", 101 to "菜单键")
            .forEach { (usage, name) -> key(usage, name, "其他") }
    }
    val byUsage = all.associateBy { it.usage }
    // Negative sources retain raw scan codes; scan-less keys use a separate keyCode range.
    fun isCustom(source: Int): Boolean = source in -65535..-1 || source in -(65536 + KeyEvent.getMaxKeyCode())..-65537
    fun customKey(source: Int): KeyboardKey {
        require(isCustom(source))
        val label = if (source > -65536) "自定义按键（扫描码 ${-source}）"
            else KeyEvent.keyCodeToString(-source - 65536).removePrefix("KEYCODE_")
        return KeyboardKey(source, label, "自定义按键")
    }
    fun capturedSource(event: KeyEvent): KeyboardKey? {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) return customKey(BACK_SOURCE)
        capturedUsage(event)?.let { return byUsage.getValue(it) }
        val source = when {
            event.scanCode in 1..65535 -> -event.scanCode
            event.keyCode in 1..KeyEvent.getMaxKeyCode() -> -(65536 + event.keyCode)
            else -> return null
        }
        return customKey(source)
    }
    fun capturedUsage(event: KeyEvent): Int? {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) return null
        if (event.keyCode == KeyEvent.KEYCODE_ESCAPE) return 41
        // Use exactly the same physical scan-code conversion as streaming capture.
        return NativeBridge.keyUsage(event.scanCode).takeIf { it in byUsage }
    }
}

/** Global keyboard mappings. Negative sources identify custom Android keys; targets are HID usages. */
class KeyboardMappingStore(context: Context, name: String = "keyboard-mappings") {
    private val preferences = context.getSharedPreferences(name, 0)
    fun load(): Map<Int, Int> {
        val json = JSONObject(preferences.getString("mappings", null) ?: encode(defaults))
        return json.keys().asSequence().associate { it.toInt() to json.getInt(it) }.also(::validate)
    }
    fun save(mappings: Map<Int, Int>) {
        validate(mappings)
        check(preferences.edit().putString("mappings", encode(mappings)).commit()) { "Keyboard mappings could not be saved" }
    }
    companion object {
        val defaults: Map<Int, Int> = mapOf(KeyboardKeys.BACK_SOURCE to 41)
        fun encode(mappings: Map<Int, Int>): String = JSONObject(
            mappings.filter { (source, target) -> source != target }.mapKeys { it.key.toString() }).toString()
        private fun validate(mappings: Map<Int, Int>) {
            require(mappings.all { (source, target) -> (source in KeyboardKeys.byUsage || KeyboardKeys.isCustom(source)) && target in KeyboardKeys.byUsage })
        }
    }
}
