package moe.rosmontis.hamster

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import java.util.concurrent.atomic.AtomicBoolean

/** Prepares before Ready; recording starts only after the authenticated session is connected. */
class MicrophoneCapture(private val deliver: (ByteArray, Long) -> Boolean, private val failure: (String) -> Unit) : AutoCloseable {
    private val closed = AtomicBoolean(false)
    private var recorder: AudioRecord? = null
    private var worker: Thread? = null
    private var frameBytes = 0
    private var sampleRate = 0
    private var channels = 0

    @SuppressLint("MissingPermission")
    @Synchronized fun prepare(format: StreamFormat) {
        check(!closed.get() && recorder == null)
        sampleRate = format.sampleRate
        channels = format.channels
        val mask = if (channels == 1) AudioFormat.CHANNEL_IN_MONO else AudioFormat.CHANNEL_IN_STEREO
        frameBytes = sampleRate / 50 * channels * 2
        val minimum = AudioRecord.getMinBufferSize(sampleRate, mask, AudioFormat.ENCODING_PCM_16BIT)
        check(minimum > 0) { "麦克风不支持所选音频格式" }
        val created = AudioRecord.Builder().setAudioSource(MediaRecorder.AudioSource.MIC)
            .setAudioFormat(AudioFormat.Builder().setSampleRate(sampleRate).setChannelMask(mask)
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
            .setBufferSizeInBytes(maxOf(minimum * 2, frameBytes * 4)).build()
        if (created.state != AudioRecord.STATE_INITIALIZED) {
            created.release()
            error("麦克风初始化失败")
        }
        recorder = created
    }
    @Synchronized fun start() {
        if (closed.get() || worker != null) return
        val record = recorder ?: return
        worker = Thread({
            try {
                if (!closed.get()) record.startRecording()
                if (!closed.get()) check(record.recordingState == AudioRecord.RECORDSTATE_RECORDING) { "无法开始录音" }
                var frames = 0L
                while (!closed.get()) {
                    val bytes = ByteArray(frameBytes)
                    var offset = 0
                    while (offset < bytes.size && !closed.get()) {
                        val count = record.read(bytes, offset, bytes.size - offset, AudioRecord.READ_BLOCKING)
                        if (closed.get()) break
                        check(count > 0) { "麦克风读取失败：$count" }
                        offset += count
                    }
                    if (!closed.get() && !deliver(bytes, frames * 20_000L)) break
                    frames++
                }
            } catch (error: Exception) {
                if (!closed.get()) failure(error.message ?: "麦克风采集失败")
            } finally {
                runCatching { record.stop() }
                record.release()
            }
        }, "hamster-microphone").apply { start() }
    }
    @Synchronized override fun close() {
        if (!closed.compareAndSet(false, true)) return
        val record = recorder
        recorder = null
        runCatching { record?.stop() }
        if (worker == null) record?.release()
    }
}
