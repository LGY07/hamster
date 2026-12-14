package moe.rosmontis.hamster

import android.os.Handler
import android.os.Looper
import android.view.Surface
import androidx.annotation.Keep
import org.json.JSONObject
import org.json.JSONArray
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

@Keep
object NativeBridge {
    init { System.loadLibrary("hamster_android") }
    @JvmStatic external fun pyroCreate(format: String, acceleration: String): Long
    @JvmStatic external fun releaseVideoPacket(token: Long)
    @JvmStatic external fun pyroDecodePacket(id: Long, token: Long): IntArray
    @JvmStatic external fun pyroRenderPacketSurface(id: Long, token: Long): Boolean
    @JvmStatic external fun pyroDecode(id: Long, data: ByteArray, timestampUs: Long): IntArray
    @JvmStatic external fun pyroIsHardware(id: Long): Boolean
    @JvmStatic external fun pyroBackend(id: Long): String
    @JvmStatic external fun pyroDestroy(id: Long)
    @JvmStatic external fun pyroCreateSurface(format: String, surface: Surface): Long
    @JvmStatic external fun pyroRenderSurface(id: Long, data: ByteArray, timestampUs: Long): Boolean
    @JvmStatic external fun pyroDestroySurface(id: Long)
    @JvmStatic external fun create(): Long
    @JvmStatic external fun run(id: Long, request: String, key: String, callback: NativeCallbacks): String?
    @JvmStatic external fun stop(id: Long)
    @JvmStatic external fun keyframe(id: Long)
    @JvmStatic external fun captureStart(id: Long, context: android.content.Context, view: android.view.View, mappings: String): Long
    @JvmStatic external fun keyUsage(scanCode: Int): Int
    @JvmStatic external fun captureStop(id: Long)
    @JvmStatic external fun input(id: Long, event: String): Boolean
    @JvmStatic external fun usbBind(id: Long, manager: dev.hamster.input.UsbPeripheralManager)
    @JvmStatic external fun usbChanged(id: Long)
    @JvmStatic external fun microphone(id: Long, pcm: ByteArray, timestampUs: Long): Boolean
}

data class StreamFormat(
    val codec: String, val width: Int, val height: Int, val fps: Int,
    val sampleRate: Int, val channels: Int, val mouse: Boolean, val keyboard: Boolean,
    val bitrateKbps: Int, val encryption: String,
    val audioCodec: String, val touchpad: Boolean, val touchscreen: Boolean,
    val usb: Boolean, val microphone: Boolean, val privacy: Boolean,
) {
    companion object {
        fun parse(json: String): StreamFormat {
            val root = JSONObject(json)
            val video = root.getJSONObject("video")
            val audio = root.getJSONObject("audio")
            val permissions = root.getJSONObject("permissions")
            return StreamFormat(video.getString("codec"), video.getInt("width"), video.getInt("height"),
                video.getInt("fps"), audio.getInt("sample_rate"), audio.getInt("channels"),
                permissions.getBoolean("mouse"), permissions.getBoolean("keyboard"),
                video.getInt("bitrate_kbps"), root.getString("encryption"),
                audio.getString("codec"), permissions.getBoolean("touchpad"), permissions.getBoolean("touchscreen"),
                permissions.getBoolean("usb"), permissions.getBoolean("microphone"), permissions.getBoolean("privacy"))
        }
    }
}

@Keep
interface NativeCallbacks {
    fun onPrepare(json: String)
    fun onConnected(json: String)
    fun onVideo(data: ByteArray, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long, clockUncertaintyUs: Long)
    fun onNativeVideo(token: Long, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long, clockUncertaintyUs: Long)
    fun onAudio(data: ByteArray)
    fun onStats(received: Long, retransmissions: Long, expired: Long)
}

@Keep
class NativeSession(pyroPolicy: PyroWavePolicy, private val mediaCodecPolicy: MediaCodecPolicy, private val usb: dev.hamster.input.UsbPeripheralManager, private val listener: Listener) : NativeCallbacks {
    interface Listener {
        fun backend(name: String)
        fun connected(format: StreamFormat)
        fun stats(received: Long, retransmissions: Long, expired: Long)
        fun metrics(value: LiveMediaStats) {}
        fun closed(error: String?)
    }
    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor { Thread(it, "hamster-network") }
    private val stopped = AtomicBoolean(false)
    private val failure = AtomicReference<String?>(null)
    private val id = NativeBridge.create()
    private var capture = 0L
    private var captureView: android.view.View? = null
    private val media = MediaPipeline(pyroPolicy, mediaCodecPolicy, { NativeBridge.keyframe(id) }, { name ->
        main.post { if (!stopped.get()) listener.backend(name) }
    }, { error ->
        failure.compareAndSet(null, error)
        NativeBridge.stop(id)
    }, metrics = { value ->
        main.post { if (!stopped.get()) listener.metrics(value) }
    })

    private val microphone = MicrophoneCapture({ pcm, timestamp -> NativeBridge.microphone(id, pcm, timestamp) }) { error ->
        failure.compareAndSet(null, error)
        NativeBridge.stop(id)
    }

    fun usbChanged() { NativeBridge.usbChanged(id) }
    fun start(request: String, key: String) {
        NativeBridge.usbBind(id, usb)
        worker.execute {
            val error = try {
                val actualRequest = JSONObject(request).put("video_codecs",
                    JSONArray(listOf("hevc", "av1", "pyro_wave").filter { MediaPipeline.supports(it, mediaCodecPolicy) }))
                NativeBridge.run(id, actualRequest.toString(), key, this)?.takeIf { it.isNotEmpty() }
            }
                catch (error: Exception) { android.util.Log.e("HamsterSession", "Session worker failed", error); error.message ?: "连接失败" }
            microphone.close()
            media.close()
            main.post { releaseCapture(); stopped.set(true); listener.closed(failure.get() ?: error) }
        }
        worker.shutdown()
    }
    fun surface(surface: Surface?) { media.surface(surface) }
    fun capture(view: android.view.View, mappings: String) {
        if (stopped.get() || captureView === view) return
        releaseCapture()
        dev.hamster.input.InputBridge.backMappingEnabled = JSONObject(mappings).has(KeyboardKeys.BACK_SOURCE.toString())
        capture = NativeBridge.captureStart(id, view.context, view, mappings)
        captureView = view
    }
    fun releaseCapture() {
        captureView?.let { dev.hamster.input.InputBridge.suspendCapture(it) }
        if (capture != 0L) NativeBridge.captureStop(capture)
        capture = 0L; captureView = null
    }
    fun close() {
        imeQueue.clear()
        releaseCapture()
        if (stopped.compareAndSet(false, true)) { NativeBridge.stop(id); microphone.close(); media.close() }
    }
    fun send(event: String) {
        if (!stopped.get() && !NativeBridge.input(id, event)) {
            failure.compareAndSet(null, "输入队列已满，连接已停止以释放按键")
            close()
        }
    }
    private val imeQueue = ImeSendQueue(main, { stopped.get() }, { NativeBridge.input(id, it) })
    fun imeText(text: String) = imeQueue.text(text)
    fun imeKey(usage: Int, pressed: Boolean) = imeQueue.key(usage, pressed)
    fun requestKeyframe() { NativeBridge.keyframe(id) }

    // Called before Ready on the JNI worker; preparation waits for the media worker.
    override fun onPrepare(json: String) {
        val format = StreamFormat.parse(json)
        media.prepareBlocking(format)
        if (format.microphone) microphone.prepare(format)
    }

    override fun onConnected(json: String) {
        val format = StreamFormat.parse(json)
        if (format.microphone) microphone.start()
        main.post { if (!stopped.get()) listener.connected(format) }
    }
    override fun onVideo(data: ByteArray, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long, clockUncertaintyUs: Long) {
        media.video(data, timestampUs, keyframe, captureAgeUs, clockUncertaintyUs)
    }
    override fun onNativeVideo(token: Long, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long, clockUncertaintyUs: Long) {
        media.nativeVideo(token, timestampUs, keyframe, captureAgeUs, clockUncertaintyUs)
    }
    override fun onAudio(data: ByteArray) { media.audio(data) }
    override fun onStats(received: Long, retransmissions: Long, expired: Long) {
        main.post { if (!stopped.get()) listener.stats(received, retransmissions, expired) }
    }
}
