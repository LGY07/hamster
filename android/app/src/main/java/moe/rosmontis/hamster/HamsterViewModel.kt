package moe.rosmontis.hamster

import android.app.Application
import android.view.Surface
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.util.UUID

data class ConnectionSettings(
    val endpoint: String = "", val codec: String = "av1", val width: Int = 1920,
    val height: Int = 1080, val fps: Int = 60, val bitrateKbps: Int = 20000,
    val audioCodec: String = "opus", val sampleRate: Int = 48000, val channels: Int = 2,
    val keyboard: Boolean = true, val mouse: Boolean = true,
    val touchpad: Boolean = true, val touchscreen: Boolean = true,
    val usb: Boolean = true, val microphone: Boolean = false,
    val blackScreen: Boolean = false, val muteLocalAudio: Boolean = false,
    val strictPreset: Boolean = false,
    val advanced: TransportSettings = TransportSettings(),
) {
    fun withAudioCodec(value: String): ConnectionSettings =
        copy(audioCodec = value, sampleRate = if (value == "opus") 48000 else sampleRate)
    fun withCodec(value: String): ConnectionSettings = copy(codec = value, bitrateKbps = recommendedBitrateKbps(value))
    companion object {
        fun fromJson(json: JSONObject): ConnectionSettings {
            val permissions = json.optJSONObject("permissions")
            val privacy = json.optJSONObject("privacy")
            return ConnectionSettings(
                endpoint = json.optString("endpoint", ""), codec = json.getString("codec"),
                width = json.getInt("width"), height = json.getInt("height"),
                fps = json.getInt("fps"), bitrateKbps = json.getInt("bitrate_kbps"),
                audioCodec = json.getString("audio_codec"),
                strictPreset = json.optBoolean("strict_preset", false),
                advanced = json.optJSONObject("transport")?.let(TransportSettings::fromJson)
                    ?: TransportSettings.legacy(AdvancedStreamSettings.fromJson((json.optJSONObject("stream") ?: JSONObject()).apply {
                        put("gcc_enabled", json.optBoolean("gcc_enabled", json.optBoolean("cdg_enabled", false)))
                    })),
                sampleRate = json.optInt("sample_rate", 48000), channels = json.optInt("channels", 2),
                keyboard = permissions?.optBoolean("keyboard", true) ?: true,
                mouse = permissions?.optBoolean("mouse", true) ?: true,
                touchpad = permissions?.optBoolean("touchpad", true) ?: true,
                touchscreen = permissions?.optBoolean("touchscreen", true) ?: true,
                usb = permissions?.optBoolean("usb", false) ?: false,
                microphone = permissions?.optBoolean("microphone", false) ?: false,
                blackScreen = privacy?.optBoolean("black_screen", false) ?: false,
                muteLocalAudio = privacy?.optBoolean("mute_local_audio", false) ?: false)
        }
        fun recommendedBitrateKbps(codec: String): Int = when (codec) {
            "av1" -> 20000
            "pyro_wave" -> 300000
            else -> 20000
        }
    }
    fun validationError(): String? = when {
        advanced.validationError() != null -> advanced.validationError()
        audioCodec !in listOf("opus", "pcm_s16_le") -> "不支持的音频编码"
        sampleRate !in listOf(8000, 12000, 16000, 24000, 44100, 48000, 96000) -> "不支持的音频采样率"
        audioCodec == "opus" && sampleRate != 48000 -> "Opus 需要 48 kHz 采样率"
        channels !in 1..2 -> "声道数须为 1 或 2"
        width !in 2..8192 || height !in 2..8192 || width % 2 != 0 || height % 2 != 0 -> "宽高须为 2–8192 的偶数"
        fps !in 1..240 -> "帧率范围为 1–240 fps"
        bitrateKbps !in 64..500000 -> "码率范围为 64–500000 kbps（最高 500 Mbps）"
        else -> null
    }
    fun request(): String = JSONObject().put("endpoint", endpoint.trim()).put("codec", codec)
        .put("width", width).put("height", height).put("fps", fps)
        .put("bitrate_kbps", bitrateKbps).put("audio_codec", audioCodec)
        .put("sample_rate", sampleRate).put("channels", channels).put("strict_preset", strictPreset)
        .put("permissions", JSONObject().put("keyboard", keyboard).put("mouse", mouse)
            .put("touchpad", touchpad).put("touchscreen", touchscreen).put("usb", usb)
            .put("microphone", microphone).put("privacy", blackScreen || muteLocalAudio))
        .put("privacy", JSONObject().put("black_screen", blackScreen).put("mute_local_audio", muteLocalAudio))
        .put("transport", advanced.json())
        .put("encryption", "chacha20_poly1305").toString()
}
enum class PyroWavePolicy(val wire: String, val label: String, val description: String) {
    AUTO("auto", "GPU 优先", "GPU 初始化失败时回退 CPU"),
    HARDWARE_ONLY("hardware_only", "仅 GPU", "GPU 不可用时报告错误"),
    SOFTWARE("software", "仅 CPU", "使用软件解码，不初始化 GPU"),
}

enum class MediaCodecPolicy(val wire: String, val label: String, val description: String) {
    AUTO("auto", "硬件优先", "硬件初始化失败时尝试软件解码"),
    HARDWARE_ONLY("hardware_only", "仅硬件", "无可用硬件解码器时报告错误"),
    SOFTWARE("software", "仅软件", "使用系统软件解码器"),
}

data class DecoderOverview(
    val hevc: String = "正在查询…", val av1: String = "正在查询…", val pyroWave: String = "正在初始化…",
)

data class AppState(
    val decoders: DecoderOverview = DecoderOverview(),
    val pyroPolicy: PyroWavePolicy = PyroWavePolicy.AUTO,
    val mediaCodecPolicy: MediaCodecPolicy = MediaCodecPolicy.AUTO,
    val accessibilityKeyboard: Boolean = false, val accessibilityKeyboardAvailable: Boolean = false,
    val keyboardMappings: Map<Int, Int> = emptyMap(),
    val devices: List<DeviceProfile> = emptyList(),
    val usbHost: dev.hamster.input.UsbHostStatus? = null,
    val instances: List<SavedInstance> = emptyList(),
    val activeSettings: ConnectionSettings = ConnectionSettings(), val activeName: String = "",
    val settings: ConnectionSettings = ConnectionSettings(), val hosts: List<Host> = emptyList(),
    val scanning: Boolean = false, val streaming: Boolean = false, val format: StreamFormat? = null,
    val backend: String? = null, val metrics: LiveMediaStats? = null,
    val received: Long = 0, val retransmissions: Long = 0, val expired: Long = 0,
)
class HamsterViewModel(application: Application) : AndroidViewModel(application) {
    private val instanceStore = InstanceStore(application)
    private val preferences = application.getSharedPreferences("connection", 0)
    private val keyboardMappingStore = KeyboardMappingStore(application)
    private val errorMessages = Channel<String>(Channel.BUFFERED)
    val errors = errorMessages.receiveAsFlow()
    private val microphoneRequests = Channel<Unit>(Channel.CONFLATED)
    val microphonePermissionRequests = microphoneRequests.receiveAsFlow()
    private var pendingMicrophoneConnection: (() -> Unit)? = null
    fun microphonePermissionResult(granted: Boolean) {
        val pending = pendingMicrophoneConnection
        pendingMicrophoneConnection = null
        if (granted) pending?.invoke() else if (pending != null) showError("未授予麦克风权限，无法按预设连接")
    }
    private val mutableState = MutableStateFlow(AppState(
        keyboardMappings = keyboardMappingStore.load(),
        accessibilityKeyboard = preferences.getBoolean("accessibility_keyboard", false),
        accessibilityKeyboardAvailable = KeyboardCaptureService.isEnabled(application),
        pyroPolicy = PyroWavePolicy.entries.firstOrNull { it.wire == preferences.getString("pyro_acceleration", "auto") }
            ?: PyroWavePolicy.AUTO,
        mediaCodecPolicy = MediaCodecPolicy.entries.firstOrNull { it.wire == preferences.getString("mediacodec_acceleration", "auto") }
            ?: MediaCodecPolicy.AUTO,
        settings = ConnectionSettings(
        advanced = legacyAdvancedSettings(),
        codec = preferences.getString("codec", "av1") ?: "av1",
        audioCodec = preferences.getString("audio_codec", "opus") ?: "opus",
        strictPreset = preferences.getBoolean("strict_preset", false),
        sampleRate = preferences.getInt("sample_rate", 48000), channels = preferences.getInt("channels", 2),
        keyboard = preferences.getBoolean("keyboard", true), mouse = preferences.getBoolean("mouse", true),
        touchpad = preferences.getBoolean("touchpad", true), touchscreen = preferences.getBoolean("touchscreen", true),
        usb = preferences.getBoolean("usb", true), microphone = preferences.getBoolean("microphone", false),
        blackScreen = preferences.getBoolean("black_screen", false), muteLocalAudio = preferences.getBoolean("mute_local_audio", false),
        width = preferences.getInt("width", 1920), height = preferences.getInt("height", 1080),
        fps = preferences.getInt("fps", 60), bitrateKbps = preferences.getInt("bitrate_kbps", 20000))))
    val state = mutableState.asStateFlow()
    private val deviceStore = DeviceStore(application,
        hostChanged = { status -> mutableState.update { it.copy(usbHost = status) } }
    ) { devices -> mutableState.update { it.copy(devices = devices) }; session?.usbChanged() }
    fun refreshDevices() {
        try { deviceStore.refresh() } catch (_: Exception) { showError("无法扫描 USB 设备，请重试") }
    }
    fun setDeviceEnabled(profile: DeviceProfile, enabled: Boolean) {
        try { deviceStore.setEnabled(profile, enabled) }
        catch (_: Exception) { showError("无法授权 USB 设备，请重试") }
    }
    fun refreshKeyboardCapture() {
        mutableState.update { it.copy(accessibilityKeyboardAvailable = KeyboardCaptureService.isEnabled(getApplication())) }
    }
    fun accessibilityKeyboard(enabled: Boolean) {
        preferences.edit().putBoolean("accessibility_keyboard", enabled).apply()
        if (!enabled) dev.hamster.input.InputBridge.releaseKeyboardState()
        mutableState.update { it.copy(accessibilityKeyboard = enabled) }
    }
    fun setKeyboardMapping(source: Int, target: Int): Boolean = saveKeyboardMappings(
        if (source == target) state.value.keyboardMappings - source else state.value.keyboardMappings + (source to target))
    fun deleteKeyboardMapping(source: Int): Boolean = saveKeyboardMappings(state.value.keyboardMappings - source)
    fun resetKeyboardMappings(): Boolean = saveKeyboardMappings(KeyboardMappingStore.defaults)
    private fun saveKeyboardMappings(mappings: Map<Int, Int>): Boolean = try {
        keyboardMappingStore.save(mappings)
        mutableState.update { it.copy(keyboardMappings = mappings) }
        true
    } catch (_: Exception) {
        showError("无法保存键盘映射，请重试")
        false
    }
    fun capture(view: android.view.View) {
        if (state.value.format == null) return
        try { session?.capture(view, KeyboardMappingStore.encode(state.value.keyboardMappings)) }
        catch (_: Exception) { disconnect(); showError("无法启动输入采集") }
    }
    fun releaseCapture() { session?.releaseCapture() }
    private var session: NativeSession? = null
    private var generation = 0
    private var scanJob: Job? = null
    private val discovery = HostDiscovery(application,
        { hosts -> mutableState.update { it.copy(hosts = hosts) } },
        { error -> mutableState.update { it.copy(scanning = false) }; showError(error) })
    val hevcSupported = MediaPipeline.supports("hevc")
    val av1Supported = MediaPipeline.supports("av1")

    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    private val decoderDispatcher = Dispatchers.Default.limitedParallelism(1)
    private var pyroProbeJob: Job? = null
    fun pyroPolicy(value: PyroWavePolicy) {
        preferences.edit().putString("pyro_acceleration", value.wire).apply()
        mutableState.update { it.copy(pyroPolicy = value, decoders = it.decoders.copy(pyroWave = "正在初始化…")) }
        probePyroWave()
    }
    private fun probePyroWave() {
        pyroProbeJob?.cancel()
        val policy = state.value.pyroPolicy
        pyroProbeJob = viewModelScope.launch {
            val summary = withContext(decoderDispatcher) { MediaPipeline.probePyroWave(policy) }
            mutableState.update { it.copy(decoders = it.decoders.copy(pyroWave = summary)) }
        }
    }
    private var mediaCodecProbeJob: Job? = null
    fun mediaCodecPolicy(value: MediaCodecPolicy) {
        preferences.edit().putString("mediacodec_acceleration", value.wire).apply()
        mutableState.update { it.copy(mediaCodecPolicy = value,
            decoders = it.decoders.copy(hevc = "正在查询…", av1 = "正在查询…")) }
        probeMediaCodec()
    }
    private fun probeMediaCodec() {
        mediaCodecProbeJob?.cancel()
        val policy = state.value.mediaCodecPolicy
        mediaCodecProbeJob = viewModelScope.launch {
            val (hevc, av1) = withContext(decoderDispatcher) {
                MediaPipeline.decoderSummary("hevc", policy) to MediaPipeline.decoderSummary("av1", policy)
            }
            mutableState.update { it.copy(decoders = it.decoders.copy(hevc = hevc, av1 = av1)) }
        }
    }
    init {
        probePyroWave()
        probeMediaCodec()
        try { mutableState.update { it.copy(instances = instanceStore.load(legacyAdvancedSettings())) } }
        catch (_: Exception) { showError("无法读取已保存的实例，请检查应用存储") }
    }
    private fun legacyAdvancedSettings(): TransportSettings = runCatching {
        preferences.getString("transport_defaults", null)?.let { TransportSettings.fromJson(JSONObject(it)) }
            ?: TransportSettings.legacy(AdvancedStreamSettings.fromJson(JSONObject(preferences.getString("advanced_stream", "{}") ?: "{}")))
    }.getOrDefault(TransportSettings())
    fun settings(value: ConnectionSettings) {
        if (value.validationError() == null) preferences.edit().putString("codec", value.codec).putInt("width", value.width)
            .putInt("height", value.height).putInt("fps", value.fps).putInt("bitrate_kbps", value.bitrateKbps).putString("audio_codec", value.audioCodec)
            .putInt("sample_rate", value.sampleRate).putInt("channels", value.channels)
            .putString("transport_defaults", value.advanced.json().toString())
            .putBoolean("strict_preset", value.strictPreset)
            .putBoolean("keyboard", value.keyboard).putBoolean("mouse", value.mouse)
            .putBoolean("touchpad", value.touchpad).putBoolean("touchscreen", value.touchscreen)
            .putBoolean("usb", value.usb).putBoolean("microphone", value.microphone)
            .putBoolean("black_screen", value.blackScreen).putBoolean("mute_local_audio", value.muteLocalAudio).apply()
        mutableState.update { it.copy(settings = value) }
    }
    fun saveInstance(id: String?, name: String, settings: ConnectionSettings, key: String): Boolean {
        settings.validationError()?.let { showError(it); return false }
        if (name.isBlank()) { showError("请输入实例名称"); return false }
        if (settings.endpoint.isBlank()) { showError("请输入主机地址"); return false }
        if (!Regex("[0-9a-fA-F]{64}").matches(key.trim())) { showError("请输入 64 位十六进制共享密钥"); return false }
        return try {
            val instance = SavedInstance(id ?: UUID.randomUUID().toString(), name.trim(),
                settings.copy(endpoint = settings.endpoint.trim()), instanceStore.encrypt(key.trim()))
            val instances = state.value.instances.toMutableList()
            val index = instances.indexOfFirst { it.id == instance.id }
            if (index >= 0) instances[index] = instance else instances.add(instance)
            instanceStore.save(instances)
            mutableState.update { it.copy(instances = instances) }
            true
        } catch (_: Exception) { showError("无法加密或保存实例，请重试"); false }
    }
    fun instanceKey(instance: SavedInstance): String? = try { instanceStore.decrypt(instance.encryptedKey) }
        catch (_: Exception) { showError("无法读取此实例的密钥，请编辑实例并重新输入"); null }
    fun deleteInstance(instance: SavedInstance) {
        try {
            val instances = state.value.instances.filterNot { it.id == instance.id }
            instanceStore.save(instances)
            mutableState.update { it.copy(instances = instances) }
        } catch (_: Exception) { showError("无法删除实例，请重试") }
    }
    fun connect(instance: SavedInstance) {
        val key = instanceKey(instance) ?: return
        connect(instance.settings, instance.name, key)
    }
    fun scan() {
        scanJob?.cancel()
        mutableState.update { it.copy(scanning = true) }
        discovery.start()
        scanJob = viewModelScope.launch { delay(10_000); mutableState.update { it.copy(scanning = false) } }
    }
    private fun connect(settings: ConnectionSettings, name: String, key: String) {
        if (!Regex("[0-9a-fA-F]{64}").matches(key.trim())) { showError("请输入主机的 64 位十六进制共享密钥"); return }
        if (settings.endpoint.isBlank()) { showError("请选择主机或输入域名或 IP:端口"); return }
        disconnect()
        if (settings.microphone && androidx.core.content.ContextCompat.checkSelfPermission(
                getApplication(), android.Manifest.permission.RECORD_AUDIO) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            pendingMicrophoneConnection = { connect(settings, name, key) }
            microphoneRequests.trySend(Unit)
            return
        }
        discovery.stop(); scanJob?.cancel()
        val token = generation
        try {
            val created = NativeSession(state.value.pyroPolicy, state.value.mediaCodecPolicy, deviceStore.usb, object : NativeSession.Listener {
                override fun backend(name: String) {
                    if (token == generation) mutableState.update { it.copy(backend = name) }
                }
                override fun connected(format: StreamFormat) {
                    if (token == generation) {
                        mutableState.update { it.copy(format = format) }
                        val changes = buildList {
                            if ((settings.blackScreen || settings.muteLocalAudio) && !format.privacy) add("本次未启用隐私保护")
                            fun videoName(codec: String) = when (codec) { "av1" -> "AV1"; "hevc" -> "HEVC"; else -> "PyroWave" }
                            fun audioName(codec: String) = if (codec == "opus") "Opus" else "PCM S16LE"
                            if (settings.codec != format.codec) add("视频 ${videoName(settings.codec)} → ${videoName(format.codec)}")
                            if (settings.audioCodec != format.audioCodec) add("音频 ${audioName(settings.audioCodec)} → ${audioName(format.audioCodec)}")
                            if (settings.sampleRate != format.sampleRate) add("采样率 ${format.sampleRate / 1000.0} kHz")
                            val disabled = buildList {
                                if (settings.keyboard && !format.keyboard) add("键盘")
                                if (settings.mouse && !format.mouse) add("鼠标")
                                if (settings.touchpad && !format.touchpad) add("触控板")
                                if (settings.touchscreen && !format.touchscreen) add("触屏")
                                if (settings.usb && !format.usb) add("USB")
                                if (settings.microphone && !format.microphone) add("麦克风")
                            }
                            if (disabled.isNotEmpty()) add("已关闭：${disabled.joinToString("、")}")
                        }
                        if (changes.isNotEmpty()) showError(changes.joinToString("；"))
                    }
                }
                override fun stats(received: Long, retransmissions: Long, expired: Long) {
                    if (token == generation) mutableState.update { it.copy(received = received, retransmissions = retransmissions, expired = expired) }
                }
                override fun metrics(value: LiveMediaStats) {
                    if (token == generation) mutableState.update { it.copy(metrics = value) }
                }
                override fun closed(error: String?) {
                    if (token == generation) {
                        session = null
                        mutableState.update { it.copy(streaming = false, format = null) }
                        error?.let(::showError)
                    }
                }
            })
            session = created
            mutableState.update { it.copy(activeSettings = settings, activeName = name, streaming = true, scanning = false, format = null, backend = null, metrics = null, received = 0, retransmissions = 0, expired = 0) }
            val advanced = settings.advanced
            require(advanced.validationError() == null) { advanced.validationError() ?: "高级串流设置无效" }
            val request = JSONObject(settings.request())
            created.start(request.toString(), key.trim())
        } catch (error: LinkageError) { disconnect(); showError("无法载入手机架构的原生库：${error.message}") }
          catch (error: Exception) { disconnect(); showError(error.message ?: "连接失败") }
    }
    fun disconnect() {
        pendingMicrophoneConnection = null
        generation++
        session?.close(); session = null
        mutableState.update { it.copy(streaming = false, format = null) }
    }
    fun surface(surface: Surface?) { session?.surface(surface) }
    fun click(right: Boolean = false) {
        if (state.value.format?.mouse != true) return
        val button = if (right) 1 else 0
        for (pressed in listOf(true, false)) session?.send(JSONObject().put("MouseButton",
            JSONObject().put("button", button).put("pressed", pressed)).toString())
    }
    fun key(usage: Int, pressed: Boolean) {
        if (state.value.format?.keyboard == true) session?.send(JSONObject().put("Key",
            JSONObject().put("usage", usage).put("pressed", pressed)).toString())
    }
    fun sendKeyboardText(text: String) {
        if (state.value.format?.keyboard == true) session?.imeText(text)
    }
    fun imeKey(usage: Int, pressed: Boolean) {
        if (state.value.format?.keyboard == true) session?.imeKey(usage, pressed)
    }
    fun keyframe() { session?.requestKeyframe() }
    private fun showError(message: String) { viewModelScope.launch { errorMessages.send(message) } }
    override fun onCleared() { deviceStore.close(); discovery.stop(); scanJob?.cancel(); disconnect(); super.onCleared() }
}
