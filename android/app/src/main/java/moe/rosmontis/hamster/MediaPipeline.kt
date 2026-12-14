package moe.rosmontis.hamster

import android.graphics.Bitmap
import android.graphics.Rect
import org.json.JSONObject
import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

data class LiveMediaStats(val fps: Double, val latencyMs: Double?, val gpuSubmission: Boolean,
    val captureLatencyMs: Double? = null, val clockUncertaintyMs: Double? = null,
    val captureMeasurement: String = "unavailable")

/** Network callbacks enqueue bounded packets; video and audio have independent device workers. */
class MediaPipeline(private val pyroPolicy: PyroWavePolicy, private val mediaCodecPolicy: MediaCodecPolicy, private val keyframe: () -> Unit, private val backend: (String) -> Unit, private val failure: (String) -> Unit, private val pyroGpuSurface: Boolean = true, private val metrics: (LiveMediaStats) -> Unit = {}) {
    private data class Frame(val bytes: ByteArray?, val timestampUs: Long, val receivedNs: Long,
        val captureNs: Long?, val uncertaintyUs: Long, val nativePacket: Long = 0L) {
        fun release() { if (nativePacket != 0L) NativeBridge.releaseVideoPacket(nativePacket) }
    }
    private data class Arrival(val receivedNs: Long, val captureNs: Long?, val uncertaintyUs: Long)
    private val thread = HandlerThread("hamster-media", android.os.Process.THREAD_PRIORITY_DISPLAY).apply { start() }
    private val handler = Handler(thread.looper)
    private val closed = AtomicBoolean(false)
    private val waitForKeyframe = AtomicBoolean(true)
    private val videoQueue = ArrayBlockingQueue<Frame>(3)
    private val audioPlayer = AudioPlayer(failure)
    private var format: StreamFormat? = null
    private var surface: Surface? = null
    private var pyroDecoder = 0L
    private var pyroSurface = 0L
    private var bitmap: Bitmap? = null
    private var decoder: MediaCodec? = null
    private val outputInfo = MediaCodec.BufferInfo()
    // Local monotonic measurements do not include network or physical display latency.
    private val arrivals = LinkedHashMap<Long, Arrival>()
    private var submittedFrames = 0L
    private var lastPresentationNs = 0L
    private var maxPresentationGapNs = 0L
    private var presentationStalls = 0L
    private var presentationStallNs = 0L
    private fun presentationArrived() {
        val now = System.nanoTime()
        if (lastPresentationNs != 0L) {
            val gap = now - lastPresentationNs
            maxPresentationGapNs = maxOf(maxPresentationGapNs, gap)
            if (gap > 100_000_000L) { presentationStalls++; presentationStallNs += gap - 100_000_000L }
        }
        lastPresentationNs = now
    }
    private var renderedFrames = 0L
    private var renderCallbacks = 0L
    private var renderSamples = 0L
    private var invalidRenderTimestamps = 0L
    private var outputFrames = 0L
    private var outputNs = 0L
    private var maxOutputNs = 0L
    private var queueNs = 0L
    private var maxQueueNs = 0L
    private var renderNs = 0L
    private var maxRenderNs = 0L
    private var lastReportNs = System.nanoTime()
    @Volatile internal var performanceReport = "{}"
        private set
    private fun submitted(frame: Frame) {
        val wait = (System.nanoTime() - frame.receivedNs).coerceAtLeast(0)
        submittedFrames++
        queueNs += wait
        maxQueueNs = maxOf(maxQueueNs, wait)
        arrivals[frame.timestampUs] = Arrival(frame.receivedNs, frame.captureNs, frame.uncertaintyUs)
        while (arrivals.size > 128) arrivals.remove(arrivals.keys.first())
    }
    private fun outputReady(timestampUs: Long) {
        val received = arrivals[timestampUs]?.receivedNs ?: return
        val elapsed = (System.nanoTime() - received).coerceAtLeast(0)
        outputFrames++
        outputNs += elapsed
        maxOutputNs = maxOf(maxOutputNs, elapsed)
    }
    private fun rendered(timestampUs: Long, nanoTime: Long) {
        renderCallbacks++
        val received = arrivals[timestampUs]?.receivedNs ?: return
        renderedFrames++
        presentationArrived()
        val elapsed = nanoTime - received
        // Some vendor codecs echo media PTS as render time instead of a system monotonic time.
        if (elapsed < 0 || nanoTime > System.nanoTime()) {
            invalidRenderTimestamps++
            captureFinished(timestampUs, System.nanoTime(), "render_callback_arrival")
            return
        }
        renderSamples++
        renderNs += elapsed
        maxRenderNs = maxOf(maxRenderNs, elapsed)
        captureFinished(timestampUs, nanoTime, "render_callback_timestamp")
    }
    private var captureSamples = 0L
    private var captureTotalNs = 0L
    private var captureMaxNs = 0L
    private var captureUncertaintyUs = 0L
    private var captureMeasurement = "unavailable"
    private fun captureFinished(timestampUs: Long, finishedNs: Long, measurement: String) {
        val arrival = arrivals.remove(timestampUs) ?: return
        val captured = arrival.captureNs ?: return
        val elapsed = finishedNs - captured
        if (elapsed < 0) return
        captureSamples++
        captureTotalNs += elapsed
        captureMaxNs = maxOf(captureMaxNs, elapsed)
        captureUncertaintyUs = maxOf(captureUncertaintyUs, arrival.uncertaintyUs)
        captureMeasurement = measurement
    }
    private var previousRendered = 0L
    private var previousOutputs = 0L
    private var previousOutputNs = 0L
    private var previousCaptureSamples = 0L
    private var previousCaptureNs = 0L
    private fun reportPerformance() {
        val now = System.nanoTime()
        val interval = now - lastReportNs
        if (interval < 1_000_000_000L) return
        val count = outputFrames - previousOutputs
        val captureCount = captureSamples - previousCaptureSamples
        metrics(LiveMediaStats((renderedFrames - previousRendered) * 1e9 / interval,
            if (count == 0L) null else (outputNs - previousOutputNs) / count / 1e6,
            pyroSurface != 0L,
            if (captureCount == 0L) null else (captureTotalNs - previousCaptureNs) / captureCount / 1e6,
            if (captureCount == 0L) null else captureUncertaintyUs / 1000.0, captureMeasurement))
        previousCaptureSamples = captureSamples
        previousCaptureNs = captureTotalNs
        previousRendered = renderedFrames
        previousOutputs = outputFrames
        previousOutputNs = outputNs
        lastReportNs = now
        if (!BuildConfig.DEBUG) return
        performanceReport = JSONObject().put("submitted", submittedFrames).put("rendered", renderedFrames)
            .put("max_presentation_gap_ms", maxPresentationGapNs / 1e6)
            .put("presentation_stalls_over_100ms", presentationStalls)
            .put("presentation_stall_excess_ms", presentationStallNs / 1e6)
            .put("queue_ms", if (submittedFrames == 0L) 0.0 else queueNs / submittedFrames / 1e6)
            .put("max_queue_ms", maxQueueNs / 1e6)
            .put("receive_to_output_ms", if (outputFrames == 0L) JSONObject.NULL else outputNs / outputFrames / 1e6)
            .put("max_receive_to_output_ms", maxOutputNs / 1e6)
            .put("receive_to_render_ms", if (renderSamples == 0L) JSONObject.NULL else renderNs / renderSamples / 1e6)
            .put("max_receive_to_render_ms", if (renderSamples == 0L) JSONObject.NULL else maxRenderNs / 1e6)
            .put("capture_to_presentation_ms", if (captureSamples == 0L) JSONObject.NULL else captureTotalNs / captureSamples / 1e6)
            .put("max_capture_to_presentation_ms", if (captureSamples == 0L) JSONObject.NULL else captureMaxNs / 1e6)
            .put("capture_samples", captureSamples).put("clock_uncertainty_ms", captureUncertaintyUs / 1000.0)
            .put("capture_measurement", captureMeasurement)
            .put("queued", videoQueue.size).put("render_callbacks", renderCallbacks)
            .put("invalid_render_timestamps", invalidRenderTimestamps)
            .put("audio", audioPlayer.stats())
            .put("output_measurement", if (pyroSurface != 0L) "gpu_submission" else "decoder_output")
            .put("presentation", if (pyroSurface != 0L) "gpu_surface" else if (pyroDecoder != 0L) "bitmap" else "mediacodec_surface")
            .toString()
        android.util.Log.d("HamsterPerf", performanceReport)
    }
    @Volatile private var preparation: CompletableFuture<Unit>? = null

    /** Called by the network worker before Ready; the media thread owns all resource creation. */
    fun prepareBlocking(value: StreamFormat) {
        check(android.os.Looper.myLooper() != handler.looper) { "Cannot wait on the media thread" }
        val ready = CompletableFuture<Unit>()
        handler.post {
            if (closed.get()) ready.completeExceptionally(IllegalStateException("Media pipeline closed"))
            else {
                preparation = ready
                guard { format = value; prepare() }
            }
        }
        try { ready.get(4, TimeUnit.SECONDS) }
        catch (error: Exception) {
            close()
            throw IllegalStateException("无法在连接前准备媒体设备", error.cause ?: error)
        }
    }
    private fun prepared() { preparation?.complete(Unit); preparation = null }
    fun surface(value: Surface?) { handler.post { guard { surface = value; prepare() } } }
    private fun prepare() {
        decoder?.let { it.stop(); it.release() }; decoder = null
        if (pyroDecoder != 0L) { NativeBridge.pyroDestroy(pyroDecoder); pyroDecoder = 0 }
        if (pyroSurface != 0L) { NativeBridge.pyroDestroySurface(pyroSurface); pyroSurface = 0 }
        bitmap?.recycle(); bitmap = null
        clearVideoQueue()
        arrivals.clear()
        waitForKeyframe.set(true)
        val format = format ?: return
        audioPlayer.prepareBlocking(format)
        val output = surface?.takeIf { it.isValid } ?: return
        if (format.codec == "pyro_wave") {
            val json = JSONObject().put("codec", format.codec).put("width", format.width)
                .put("height", format.height).put("fps", format.fps).put("bitrate_kbps", format.bitrateKbps).toString()
            if (pyroPolicy != PyroWavePolicy.SOFTWARE && (!BuildConfig.DEBUG || pyroGpuSurface)) {
                pyroSurface = try {
                    NativeBridge.pyroCreateSurface(json, output).also {
                        check(it != 0L) { "PyroWave GPU surface was not created" }
                    }
                } catch (error: Exception) {
                    if (pyroPolicy == PyroWavePolicy.HARDWARE_ONLY) throw error
                    android.util.Log.w("HamsterMedia", "PyroWave GPU surface initialization failed; using CPU", error)
                    0L
                }
                if (pyroSurface != 0L) {
                    backend("PyroWave · GPU · Vulkan")
                    prepared()
                    keyframe()
                    return
                }
            }
            // A debug-only switch keeps the old GPU readback path available for A/B measurements.
            val fallbackPolicy = if (BuildConfig.DEBUG && !pyroGpuSurface) pyroPolicy else PyroWavePolicy.SOFTWARE
            pyroDecoder = NativeBridge.pyroCreate(json, fallbackPolicy.wire)
            backend("PyroWave · ${NativeBridge.pyroBackend(pyroDecoder)}")
            bitmap = Bitmap.createBitmap(format.width, format.height, Bitmap.Config.ARGB_8888)
            prepared()
            keyframe()
            return
        }
        val codec = createVideoDecoder(format.codec, mediaCodecPolicy) { candidate ->
            val mediaFormat = MediaFormat.createVideoFormat(mime(format.codec), format.width, format.height)
            mediaFormat.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 16 * 1024 * 1024)
            mediaFormat.setInteger(MediaFormat.KEY_FRAME_RATE, format.fps)
            mediaFormat.setInteger(MediaFormat.KEY_PRIORITY, 0)
            if (android.os.Build.VERSION.SDK_INT >= 30 &&
                candidate.codecInfo.getCapabilitiesForType(mime(format.codec))
                    .isFeatureSupported(android.media.MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) {
                mediaFormat.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            candidate.configure(mediaFormat, output, null, 0)
            candidate.setOnFrameRenderedListener(
                { _, timestamp, renderedNs -> rendered(timestamp, renderedNs) }, handler)
            candidate.start()
        }
        decoder = codec
        backend("MediaCodec · ${codec.name}")
        prepared()
        keyframe()
    }
    fun video(data: ByteArray, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long = -1, clockUncertaintyUs: Long = -1) =
        enqueueVideo(data, 0L, timestampUs, keyframe, captureAgeUs, clockUncertaintyUs)

    fun nativeVideo(token: Long, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long, clockUncertaintyUs: Long) =
        enqueueVideo(null, token, timestampUs, keyframe, captureAgeUs, clockUncertaintyUs)

    @Synchronized
    private fun clearVideoQueue() {
        while (true) (videoQueue.poll() ?: break).release()
    }

    // Serialize enqueue/clear so close cannot leave a newly enqueued native token behind.
    @Synchronized
    private fun enqueueVideo(data: ByteArray?, token: Long, timestampUs: Long, keyframe: Boolean, captureAgeUs: Long, clockUncertaintyUs: Long) {
        var owned = token != 0L
        try {
            if (closed.get()) return
            if (waitForKeyframe.get() && !keyframe) return
            if (keyframe) waitForKeyframe.set(false)
            val receivedNs = System.nanoTime()
            val frame = Frame(data, timestampUs, receivedNs,
                if (captureAgeUs in 0..60_000_000 && clockUncertaintyUs >= 0) receivedNs - captureAgeUs * 1000 else null,
                clockUncertaintyUs.coerceAtLeast(0), token)
            if (videoQueue.offer(frame)) {
                owned = false
            } else {
                // Preserve the existing overflow/reference recovery policy.
                clearVideoQueue()
                waitForKeyframe.set(true)
                if (keyframe && videoQueue.offer(frame)) {
                    waitForKeyframe.set(false)
                    owned = false
                } else this.keyframe()
            }
            wakeMedia()
        } finally {
            if (owned) NativeBridge.releaseVideoPacket(token)
        }
    }
    fun audio(data: ByteArray) {
        if (closed.get()) return
        audioPlayer.offer(data)
    }
    private val tick = object : Runnable {
        override fun run() {
            if (closed.get()) return
            guard {
                decoder?.let { codec ->
                    drainVideo(codec)
                    // Submit available dependent frames in order without one polling interval per frame.
                    for (attempt in 0 until 4) {
                        if (videoQueue.isEmpty()) break
                        val input = codec.dequeueInputBuffer(0)
                        if (input < 0) break
                        val frame = videoQueue.poll()
                        if (frame == null) {
                            codec.queueInputBuffer(input, 0, 0, 0, 0)
                            break
                        }
                        val buffer = checkNotNull(codec.getInputBuffer(input))
                        buffer.clear()
                        val bytes = checkNotNull(frame.bytes)
                        check(bytes.size <= buffer.remaining()) { "视频帧超出解码器缓冲区" }
                        buffer.put(bytes)
                        submitted(frame)
                        codec.queueInputBuffer(input, 0, bytes.size, frame.timestampUs, 0)
                    }
                    drainVideo(codec)
                }
                if (pyroDecoder != 0L || pyroSurface != 0L) {
                    // Independent frames: discard stale work instead of building latency.
                    var frame = videoQueue.poll()
                    while (true) {
                        val next = videoQueue.poll() ?: break
                        frame?.release()
                        frame = next
                    }
                    frame?.let {
                        try {
                            submitted(it)
                            if (pyroSurface != 0L) {
                                val presented = if (it.nativePacket != 0L) NativeBridge.pyroRenderPacketSurface(pyroSurface, it.nativePacket)
                                    else NativeBridge.pyroRenderSurface(pyroSurface, checkNotNull(it.bytes), it.timestampUs)
                                if (presented) {
                                    outputReady(it.timestampUs)
                                    renderedFrames++; presentationArrived(); captureFinished(it.timestampUs, System.nanoTime(), "gpu_submission")
                                } else arrivals.remove(it.timestampUs)
                                return@let
                            }
                            val pixels = if (it.nativePacket != 0L) NativeBridge.pyroDecodePacket(pyroDecoder, it.nativePacket) else NativeBridge.pyroDecode(pyroDecoder, checkNotNull(it.bytes), it.timestampUs)
                            val image = checkNotNull(bitmap)
                            image.setPixels(pixels, 0, image.width, 0, 0, image.width, image.height)
                            outputReady(it.timestampUs)
                            surface?.takeIf { output -> output.isValid }?.let { output ->
                                val canvas = output.lockCanvas(null)
                                try { canvas.drawBitmap(image, null, Rect(0, 0, canvas.width, canvas.height), null) }
                                finally { output.unlockCanvasAndPost(canvas) }
                                renderedFrames++; captureFinished(it.timestampUs, System.nanoTime(), "canvas_post")
                            }
                        } finally { it.release() }
                    }
                }
            }
            reportPerformance()
            if (!closed.get()) handler.postDelayed(this, 5)
        }
    }
    private fun drainVideo(codec: MediaCodec) {
        var latest = -1
        var latestTimestamp = 0L
        for (attempt in 0 until 8) {
            val output = codec.dequeueOutputBuffer(outputInfo, 0)
            if (output == MediaCodec.INFO_TRY_AGAIN_LATER) break
            if (output < 0) continue
            outputReady(outputInfo.presentationTimeUs)
            if (latest >= 0) {
                // Decoding preserves references; only obsolete decoded output is discarded.
                codec.releaseOutputBuffer(latest, false)
                arrivals.remove(latestTimestamp)
            }
            latest = output
            latestTimestamp = outputInfo.presentationTimeUs
        }
        if (latest >= 0) codec.releaseOutputBuffer(latest, true)
    }
    private val wakeQueued = AtomicBoolean(false)
    private val wake = Runnable {
        wakeQueued.set(false)
        handler.removeCallbacks(tick)
        tick.run()
    }
    private fun wakeMedia() {
        // At most one immediate wake is queued, even during network bursts.
        if (!closed.get() && wakeQueued.compareAndSet(false, true)) handler.post(wake)
    }
    init { handler.post(tick) }
    private fun guard(block: () -> Unit) {
        if (closed.get()) return
        try { block() } catch (error: Exception) {
            android.util.Log.e("HamsterSession", "Media pipeline failed", error)
            preparation?.completeExceptionally(error)
            preparation = null
            failure(error.message ?: "媒体设备错误")
            close()
        }
    }
    fun close() {
        if (!closed.compareAndSet(false, true)) return
        preparation?.completeExceptionally(IllegalStateException("Media pipeline closed"))
        preparation = null
        audioPlayer.close()
        handler.post {
            runCatching { decoder?.stop() }; runCatching { decoder?.release() }; decoder = null
            if (pyroDecoder != 0L) { NativeBridge.pyroDestroy(pyroDecoder); pyroDecoder = 0 }
            if (pyroSurface != 0L) { NativeBridge.pyroDestroySurface(pyroSurface); pyroSurface = 0 }
            bitmap?.recycle(); bitmap = null
            clearVideoQueue(); arrivals.clear()
            thread.quitSafely()
        }
    }
    companion object {
        /** Called on a background worker; always release the temporary decoder. */
        fun probePyroWave(policy: PyroWavePolicy = PyroWavePolicy.AUTO): String = try {
            val id = NativeBridge.pyroCreate(JSONObject().put("codec", "pyro_wave").put("width", 1280)
                .put("height", 720).put("fps", 60).put("bitrate_kbps", 12000).toString(), policy.wire)
            check(id != 0L)
            try {
                NativeBridge.pyroBackend(id)
            } finally { NativeBridge.pyroDestroy(id) }
        } catch (_: Exception) { "初始化失败" }

        private fun isSoftware(info: android.media.MediaCodecInfo): Boolean =
            if (android.os.Build.VERSION.SDK_INT >= 29) info.isSoftwareOnly
            else listOf("omx.google.", "c2.android.", "c2.google.", "omx.ffmpeg.").any {
                info.name.startsWith(it, ignoreCase = true)
            }

        private fun isHardware(info: android.media.MediaCodecInfo): Boolean =
            if (android.os.Build.VERSION.SDK_INT >= 29) info.isHardwareAccelerated else !isSoftware(info)

        /** Auto retries initialization only; active decoding failures stop the session. */
        internal fun createVideoDecoder(codec: String, policy: MediaCodecPolicy,
            initialize: (MediaCodec) -> Unit = {}): MediaCodec {
            val candidates = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { info ->
                !info.isEncoder && info.supportedTypes.any { it.equals(mime(codec), ignoreCase = true) } &&
                    when (policy) {
                        MediaCodecPolicy.AUTO -> true
                        MediaCodecPolicy.HARDWARE_ONLY -> isHardware(info)
                        MediaCodecPolicy.SOFTWARE -> isSoftware(info)
                    }
            }.sortedBy { if (isHardware(it)) 0 else if (isSoftware(it)) 1 else 2 }
            var lastError: Exception? = null
            for (info in candidates) {
                var decoder: MediaCodec? = null
                try {
                    decoder = MediaCodec.createByCodecName(info.name)
                    initialize(decoder)
                    return decoder
                } catch (error: Exception) {
                    lastError = error
                    runCatching { decoder?.release() }
                }
            }
            throw IllegalStateException("所选策略没有可用的 ${codec.uppercase()} 解码器", lastError)
        }

        fun decoderSummary(codec: String, policy: MediaCodecPolicy = MediaCodecPolicy.AUTO): String = try {
            val decoder = createVideoDecoder(codec, policy)
            try {
                val info = decoder.codecInfo
                val kind = if (android.os.Build.VERSION.SDK_INT >= 29) {
                    when {
                        info.isHardwareAccelerated -> "硬件解码"
                        info.isSoftwareOnly -> "软件解码"
                        else -> "系统解码"
                    }
                } else "系统解码"
                "$kind · ${decoder.name}"
            } finally { decoder.release() }
        } catch (_: Exception) { "无可用解码器" }
        fun mime(codec: String): String = if (codec == "av1") "video/av01" else MediaFormat.MIMETYPE_VIDEO_HEVC
        fun supports(codec: String, policy: MediaCodecPolicy = MediaCodecPolicy.AUTO): Boolean =
            codec == "pyro_wave" || MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                !info.isEncoder && info.supportedTypes.any { type -> type.equals(mime(codec), ignoreCase = true) } &&
                    when (policy) {
                        MediaCodecPolicy.AUTO -> true
                        MediaCodecPolicy.HARDWARE_ONLY -> isHardware(info)
                        MediaCodecPolicy.SOFTWARE -> isSoftware(info)
                    }
            }
    }
}
