package moe.rosmontis.hamster

import android.os.Handler
import org.json.JSONObject

/** Main-thread commits remain queued until JNI accepts each bounded piece. */
internal class ImeSendQueue(private val main: Handler, private val stopped: () -> Boolean,
    private val send: (String) -> Boolean) {
    // The UI retains whole commits; only bounded chunks enter JNI. Full native queues are retried.
    private data class ImeCommit(val text: String? = null, val event: String? = null, var offset: Int = 0)
    private val imePending = java.util.ArrayDeque<ImeCommit>()
    private var imeScheduled = false
    private val imePump = object : Runnable {
        override fun run() { drain() }
    }
    internal fun drain() {
        main.removeCallbacks(imePump)
            imeScheduled = false
            if (stopped()) { imePending.clear(); return }
            repeat(4) {
                val item = imePending.peekFirst() ?: return
                val text = item.text
                var end = item.offset
                val event = if (text != null) {
                    // 64 Unicode scalars are at most 256 UTF-8 bytes; never split a surrogate pair.
                    var count = 0
                    while (end < text.length && count++ < 64) end += Character.charCount(text.codePointAt(end))
                    JSONObject().put("Text", text.substring(item.offset, end)).toString()
                } else checkNotNull(item.event)
                if (!send(event)) {
                    scheduleIme()
                    return
                }
                if (text == null || end == text.length) imePending.removeFirst() else item.offset = end
            }
            if (imePending.isNotEmpty()) scheduleIme()
    }
    private fun scheduleIme() {
        if (!imeScheduled && !stopped()) { imeScheduled = true; main.postDelayed(imePump, 16) }
    }
    fun text(text: String) {
        if (stopped() || text.isEmpty()) return
        val clean = text.replace("\u0000", "")
        if (clean.isEmpty()) return
        imePending.addLast(ImeCommit(text = clean))
        scheduleIme()
    }
    fun key(usage: Int, pressed: Boolean) {
        if (stopped()) return
        imePending.addLast(ImeCommit(event = JSONObject().put("Key",
            JSONObject().put("usage", usage).put("pressed", pressed)).toString()))
        scheduleIme()
    }
    fun clear() { main.removeCallbacks(imePump); imePending.clear(); imeScheduled = false }
}