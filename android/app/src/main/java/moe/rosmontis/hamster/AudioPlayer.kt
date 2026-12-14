package moe.rosmontis.hamster

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/** Audio device access stays independent of video decoding and surface recreation. */
internal class AudioPlayer(private val failure: (String) -> Unit) : AutoCloseable {
    private data class Chunk(val bytes: ByteArray, val receivedNs: Long)
    private val thread = HandlerThread("hamster-audio", Process.THREAD_PRIORITY_AUDIO).apply { start() }
    private val handler = Handler(thread.looper)
    private val closed = AtomicBoolean(false)
    private val wakeQueued = AtomicBoolean(false)
    private val queue = ArrayBlockingQueue<Chunk>(3)
    private var track: AudioTrack? = null
    private var pending: Chunk? = null
    private var offset = 0
    private var started = false
    private var startupBytes = 0L
    private var prefillBytes = 0
    private val dropped = AtomicLong()
    private val writtenBytes = AtomicLong()
    @Volatile private var underruns = 0
    fun stats() = org.json.JSONObject().put("written_bytes", writtenBytes.get())
        .put("dropped_chunks", dropped.get()).put("queued_chunks", queue.size).put("underruns", underruns)

    fun prepareBlocking(format: StreamFormat) {
        val ready = CompletableFuture<Unit>()
        check(handler.post {
            try {
                check(!closed.get()) { "Audio player closed" }
                if (track == null) {
                    val mask = if (format.channels == 1) AudioFormat.CHANNEL_OUT_MONO else AudioFormat.CHANNEL_OUT_STEREO
                    val minimum = AudioTrack.getMinBufferSize(format.sampleRate, mask, AudioFormat.ENCODING_PCM_16BIT)
                    check(minimum > 0) { "设备不支持主机音频格式" }
                    val audio = AudioTrack.Builder()
                        .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE).build())
                        .setAudioFormat(AudioFormat.Builder().setSampleRate(format.sampleRate).setChannelMask(mask)
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
                        .setBufferSizeInBytes(maxOf(minimum, format.sampleRate * format.channels * 2 / 25))
                        .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                        .setTransferMode(AudioTrack.MODE_STREAM).build()
                    track = audio
                    check(audio.state == AudioTrack.STATE_INITIALIZED) { "音频设备初始化失败" }
                    prefillBytes = format.sampleRate * format.channels * 2 / 25
                }
                ready.complete(Unit)
            } catch (error: Exception) { ready.completeExceptionally(error) }
        }) { "Audio worker stopped" }
        ready.get(2, TimeUnit.SECONDS)
    }

    fun offer(bytes: ByteArray) {
        if (closed.get()) return
        val chunk = Chunk(bytes, System.nanoTime())
        if (!queue.offer(chunk)) {
            if (queue.poll() != null) dropped.incrementAndGet()
            if (!queue.offer(chunk)) dropped.incrementAndGet()
        }
        if (wakeQueued.compareAndSet(false, true)) handler.post {
            wakeQueued.set(false)
            handler.removeCallbacks(tick)
            tick.run()
        }
    }

    private val tick = object : Runnable {
        override fun run() {
            if (closed.get()) return
            try {
                val audio = track ?: return
                // Bound work per wake. Only drop whole chunks; preserve partially written PCM.
                for (attempt in 0 until 4) {
                    if (pending == null) { pending = queue.poll(); offset = 0 }
                    val chunk = pending ?: break
                    if (offset == 0 && System.nanoTime() - chunk.receivedNs > 60_000_000L) {
                        pending = null
                        dropped.incrementAndGet()
                        continue
                    }
                    val written = audio.write(chunk.bytes, offset, chunk.bytes.size - offset, AudioTrack.WRITE_NON_BLOCKING)
                    check(written >= 0) { "音频播放失败：$written" }
                    writtenBytes.addAndGet(written.toLong())
                    if (!started) {
                        startupBytes += written
                        if (startupBytes >= minOf(prefillBytes, audio.bufferSizeInFrames * audio.channelCount * 2)) {
                            audio.play()
                            started = true
                        }
                    }
                    offset += written
                    if (offset == chunk.bytes.size) pending = null
                    else break
                }
                underruns = audio.underrunCount
                if (pending != null || queue.isNotEmpty()) handler.postDelayed(this, 2)
            } catch (error: Exception) {
                close()
                failure(error.message ?: "音频播放失败")
            }
        }
    }

    override fun close() {
        if (!closed.compareAndSet(false, true)) return
        handler.post {
            handler.removeCallbacks(tick)
            runCatching { track?.stop() }
            runCatching { track?.release() }
            track = null
            pending = null
            queue.clear()
            thread.quitSafely()
        }
    }
}
