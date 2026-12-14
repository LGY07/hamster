package moe.rosmontis.hamster

import android.content.ClipboardManager
import android.content.Context
import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

/** A focused input connection over the stream, with local composition and remote commits. */
internal class StreamImeView(context: Context, private val textCommit: (String) -> Unit,
    private val key: (Int, Boolean) -> Unit,
    private val dismissed: () -> Unit) : View(context) {
    private val ime = context.getSystemService(InputMethodManager::class.java)
    private var shown = false
    init {
        isFocusable = true
        isFocusableInTouchMode = true
        importantForAutofill = IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
        ViewCompat.setOnApplyWindowInsetsListener(this) { _, insets ->
            val visible = insets.isVisible(WindowInsetsCompat.Type.ime())
            if (visible) shown = true else if (shown) dismissed()
            insets
        }
    }
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        post { requestFocus(); ime.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT) }
    }
    override fun onCheckIsTextEditor() = true
    override fun onCreateInputConnection(info: EditorInfo): InputConnection {
        info.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        info.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_ACTION_NONE
        info.initialSelStart = 0
        info.initialSelEnd = 0
        return object : BaseInputConnection(this, true) {
            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                if (text != null) textCommit(text.toString())
                editable?.clear()
                return true
            }
            override fun finishComposingText(): Boolean {
                // Flush a composition finalized without a separate commitText call.
                val text = editable?.toString().orEmpty()
                if (text.isNotEmpty()) textCommit(text)
                editable?.clear()
                return super.finishComposingText()
            }
            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                if (beforeLength < 0 || afterLength < 0) return false
                if (!editable.isNullOrEmpty()) return super.deleteSurroundingText(beforeLength, afterLength)
                repeat(beforeLength) { stroke(42) }
                repeat(afterLength) { stroke(76) }
                return true
            }
            override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
                if (!editable.isNullOrEmpty()) return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
                return deleteSurroundingText(beforeLength, afterLength)
            }
            override fun sendKeyEvent(event: KeyEvent): Boolean = forwardKey(event)
            override fun performEditorAction(actionCode: Int): Boolean { stroke(40); return true }
            override fun performContextMenuAction(id: Int): Boolean {
                if (id != android.R.id.paste && id != android.R.id.pasteAsPlainText) return false
                val clip = context.getSystemService(ClipboardManager::class.java).primaryClip ?: return true
                for (index in 0 until clip.itemCount) commitText(clip.getItemAt(index).coerceToText(context), 1)
                return true
            }
        }
    }
    private fun stroke(usage: Int) { key(usage, true); key(usage, false) }
    private fun forwardKey(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) return false
        val usage = when (event.keyCode) {
            KeyEvent.KEYCODE_DEL -> 42
            KeyEvent.KEYCODE_FORWARD_DEL -> 76
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 40
            KeyEvent.KEYCODE_TAB -> 43
            KeyEvent.KEYCODE_ESCAPE -> 41
            KeyEvent.KEYCODE_DPAD_LEFT -> 80
            KeyEvent.KEYCODE_DPAD_RIGHT -> 79
            KeyEvent.KEYCODE_DPAD_UP -> 82
            KeyEvent.KEYCODE_DPAD_DOWN -> 81
            else -> null
        }
        if (usage != null) {
            if (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP)
                key(usage, event.action == KeyEvent.ACTION_DOWN)
            return true
        }
        if (event.action == KeyEvent.ACTION_MULTIPLE && event.characters != null) {
            textCommit(event.characters); return true
        }
        if (event.action == KeyEvent.ACTION_DOWN && event.unicodeChar > 0) {
            textCommit(String(Character.toChars(event.unicodeChar))); return true
        }
        return event.action == KeyEvent.ACTION_UP
    }
    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean = forwardKey(event) || super.onKeyDown(keyCode, event)
    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean = forwardKey(event) || super.onKeyUp(keyCode, event)
    fun closeKeyboard() { ime.hideSoftInputFromWindow(windowToken, 0); clearFocus() }
}