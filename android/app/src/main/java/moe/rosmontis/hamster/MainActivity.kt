package moe.rosmontis.hamster

import android.os.Bundle
import android.widget.Toast
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.launch
import android.content.pm.ActivityInfo
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.compose.foundation.clickable
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import kotlin.math.roundToInt
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.ComponentActivity
import androidx.activity.compose.PredictiveBackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.animation.*
import androidx.compose.animation.core.Animatable
import androidx.compose.ui.graphics.graphicsLayer
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.collect
import androidx.compose.animation.core.tween
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle

class MainActivity : ComponentActivity() {
    private val model: HamsterViewModel by viewModels()
    private val microphonePermission = registerForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()
    ) { model.microphonePermissionResult(it) }
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                model.errors.collect { message ->
                    android.util.Log.w("HamsterSession", message)
                    Toast.makeText(this@MainActivity, message, Toast.LENGTH_SHORT).show()
                }
            }
        }
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                model.microphonePermissionRequests.collect { microphonePermission.launch(android.Manifest.permission.RECORD_AUDIO) }
            }
        }
        setContent {
            HamsterTheme {
                val state by model.state.collectAsStateWithLifecycle()
                LaunchedEffect(state.streaming) {
                    requestedOrientation = if (state.streaming) ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        else ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                    WindowCompat.getInsetsController(window, window.decorView).apply {
                        systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                        if (state.streaming) hide(WindowInsetsCompat.Type.systemBars())
                        else show(WindowInsetsCompat.Type.systemBars())
                    }
                }
                Box(Modifier.fillMaxSize()) {
                    AnimatedContent(targetState = state.streaming,
                        transitionSpec = { fadeIn(tween(240)) togetherWith fadeOut(tween(180)) },
                        label = "stream transition") { streaming ->
                        if (streaming) StreamScreen(state, model) else HomeScreen(state, model)
                    }
                }
            }
        }
    }
    // Public Activity key dispatch hook; AndroidX annotates its forwarding implementation restricted.
    @android.annotation.SuppressLint("RestrictedApi")
    override fun dispatchKeyEvent(event: android.view.KeyEvent): Boolean =
        dev.hamster.input.InputBridge.dispatchCapturedKeyEvent(event) ||
            dev.hamster.input.InputBridge.dispatchKeyboardEvent(event) ||
            super.dispatchKeyEvent(event)

    override fun onResume() {
        super.onResume()
        model.refreshKeyboardCapture()
        model.refreshDevices()
    }

    override fun onStop() {
        if (!isChangingConfigurations) model.disconnect()
        super.onStop()
    }

}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun HomeScreen(state: AppState, model: HamsterViewModel) {
    var page by rememberSaveable { mutableIntStateOf(0) }
    var editing by remember { mutableStateOf<SavedInstance?>(null) }
    var editorOpen by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf<SavedInstance?>(null) }
    var defaultsOpen by rememberSaveable { mutableStateOf(false) }
    var keyboardMappingsOpen by rememberSaveable { mutableStateOf(false) }
    val showingDefaults = page == 3 && defaultsOpen
    val showingKeyboardMappings = page == 3 && keyboardMappingsOpen
    val settingsChild = when {
        showingKeyboardMappings -> "keyboard"
        showingDefaults -> "defaults"
        else -> ""
    }

    LaunchedEffect(page) { if (page != 3) { defaultsOpen = false; keyboardMappingsOpen = false } }
    Scaffold(
        topBar = { TopAppBar(
            title = {
                Crossfade(targetState = when (settingsChild) {
                    "defaults" -> "默认串流配置"
                    "keyboard" -> "键盘映射"
                    else -> listOf("概览", "实例", "外设", "设置")[page]
                },
                    animationSpec = tween(200), label = "page title") { title ->
                    Text(title, fontWeight = FontWeight.SemiBold)
                }
            },
            navigationIcon = {
                if (settingsChild.isNotEmpty()) IconButton(onClick = { defaultsOpen = false; keyboardMappingsOpen = false }) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, "返回设置")
                }
            }) },
        bottomBar = {
            NavigationBar {
                NavigationBarItem(selected = page == 0, onClick = { page = 0 },
                    icon = { Icon(Icons.Default.Home, null) }, label = { Text("概览") })
                NavigationBarItem(selected = page == 1, onClick = { page = 1 },
                    icon = { Icon(Icons.Default.Dns, null) }, label = { Text("实例") })
                NavigationBarItem(selected = page == 2, onClick = { page = 2 },
                    icon = { Icon(Icons.Default.Usb, null) }, label = { Text("外设") })
                NavigationBarItem(selected = page == 3, onClick = { page = 3 },
                    icon = { Icon(Icons.Default.Settings, null) }, label = { Text("设置") })
            }
        },
        floatingActionButton = {
            AnimatedContent(targetState = page.takeIf { it == 1 || it == 2 },
                transitionSpec = {
                    (fadeIn(tween(200)) + scaleIn(tween(240), initialScale = 0.85f)) togetherWith
                        (fadeOut(tween(120)) + scaleOut(tween(160), targetScale = 0.85f))
                }, label = "page action") { actionPage ->
                when (actionPage) {
                    1 -> ExtendedFloatingActionButton(onClick = { editing = null; editorOpen = true },
                        icon = { Icon(Icons.Default.Add, null) }, text = { Text("创建实例") })
                    2 -> ExtendedFloatingActionButton(onClick = model::refreshDevices,
                        icon = { Icon(Icons.Default.Refresh, null) }, text = { Text("刷新") })
                    else -> Unit
                }
            }
        },
    ) { padding ->
        PredictiveBackSurface(enabled = settingsChild.isNotEmpty(), onBack = { defaultsOpen = false; keyboardMappingsOpen = false }, modifier = Modifier.padding(padding)) {
            AnimatedContent(targetState = page to settingsChild,
                transitionSpec = {
                    (fadeIn(tween(240)) + slideInHorizontally(tween(280)) { it / 12 }) togetherWith
                        (fadeOut(tween(160)) + slideOutHorizontally(tween(240)) { -it / 12 })
                }, label = "page transition") { (renderPage, renderSettingsChild) ->
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            if (renderPage == 0) OverviewPage(state, { page = 1 }, { page = 2 })
            else if (renderPage == 2) DevicePage(state.devices, model,
                Modifier.widthIn(max = 720.dp).fillMaxSize().padding(horizontal = 16.dp, vertical = 8.dp))
            else if (renderPage == 3 && renderSettingsChild == "keyboard") KeyboardMappingPage(state, model,
                Modifier.widthIn(max = 720.dp).fillMaxSize().padding(top = 8.dp))
            else if (renderPage == 1 && state.instances.isEmpty())
                EmptyPage(Icons.Default.Computer, "暂无实例")
            else LazyColumn(Modifier.widthIn(max = 720.dp).fillMaxWidth(),
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 100.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (renderPage == 1) {
                    items(state.instances, key = { it.id }) { instance ->
                        var menu by remember { mutableStateOf(false) }
                        Card(onClick = { model.connect(instance) }, modifier = Modifier.fillMaxWidth(),
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                            Row(Modifier.fillMaxWidth().padding(start = 20.dp, top = 16.dp, bottom = 16.dp, end = 8.dp),
                                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                                Icon(Icons.Default.Computer, null, tint = MaterialTheme.colorScheme.primary)
                                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                    Text(instance.name, style = MaterialTheme.typography.titleMedium)
                                    Text(instance.settings.endpoint, style = MaterialTheme.typography.bodyMedium,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    Text("${instance.settings.codec.uppercase()} · ${instance.settings.height}p · ${instance.settings.fps} 帧",
                                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                                Box {
                                    IconButton(onClick = { menu = true }) { Icon(Icons.Default.MoreVert, "实例选项") }
                                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                                        DropdownMenuItem(text = { Text("连接") }, onClick = { menu = false; model.connect(instance) },
                                            leadingIcon = { Icon(Icons.Default.PlayArrow, null) })
                                        DropdownMenuItem(text = { Text("编辑") }, onClick = { menu = false; editing = instance; editorOpen = true },
                                            leadingIcon = { Icon(Icons.Default.Edit, null) })
                                        DropdownMenuItem(text = { Text("删除") }, onClick = { menu = false; deleting = instance },
                                            leadingIcon = { Icon(Icons.Default.Delete, null) })
                                    }
                                }
                            }
                        }
                    }
                } else if (renderSettingsChild == "defaults") {
                    item {
                        Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                            Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                Text("用于新建实例，已有实例可单独编辑。", style = MaterialTheme.typography.bodyMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                                ProfileControls(state.settings, model::settings, model)
                            }
                        }
                    }
                } else {
                    item {
                        Card(onClick = { defaultsOpen = true }, modifier = Modifier.fillMaxWidth(),
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                            ListItem(headlineContent = { Text("默认串流配置") },
                                supportingContent = { Text("新建实例的编码、分辨率、帧率与码率") },
                                leadingContent = { Icon(Icons.Default.Tune, null) },
                                trailingContent = { Icon(Icons.Default.ChevronRight, "打开默认串流配置") },
                                colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                        }
                    }
                    item { SectionLabel("输入") }
                    item { KeyboardCaptureSetting(state, model) }
                    item {
                        Card(onClick = { keyboardMappingsOpen = true }, modifier = Modifier.fillMaxWidth(),
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                            ListItem(headlineContent = { Text("键盘映射") },
                                supportingContent = { Text("按类别选择或捕获按键 · ${state.keyboardMappings.size} 项已修改") },
                                leadingContent = { Icon(Icons.Default.Keyboard, null) },
                                trailingContent = { Icon(Icons.Default.ChevronRight, "打开键盘映射") },
                                colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                        }
                    }
                    item { SectionLabel("解码后端") }
                    item {
                        DecoderPolicySetting("PyroWave 后端优先级", state.pyroPolicy, PyroWavePolicy.entries,
                            { it.label }, { it.description }, model::pyroPolicy)
                    }
                    item {
                        DecoderPolicySetting("HEVC / AV1 解码优先级", state.mediaCodecPolicy, MediaCodecPolicy.entries,
                            { it.label }, { it.description }, model::mediaCodecPolicy)
                    }
                    item { SectionLabel("关于") }
                    item {
                        Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
                            ListItem(headlineContent = { Text("Hamster") }, supportingContent = { Text("Android 串流客户端") },
                                leadingContent = { Icon(Icons.Default.Info, null) }, trailingContent = { Text(BuildConfig.VERSION_NAME) },
                                colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                            HorizontalDivider(Modifier.padding(horizontal = 20.dp))
                            val uriHandler = LocalUriHandler.current
                            ListItem(
                                modifier = Modifier.clickable { uriHandler.openUri("https://github.com/LGY07/hamster") },
                                headlineContent = { Text("GitHub 仓库") },
                                supportingContent = { Text("github.com/LGY07/hamster") },
                                leadingContent = { Icon(Icons.Default.Code, null) },
                                trailingContent = { Icon(Icons.Default.OpenInNew, "打开仓库") },
                                colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                            HorizontalDivider(Modifier.padding(horizontal = 20.dp))
                            ListItem(headlineContent = { Text("rat-stream") }, supportingContent = { Text("HEVC / AV1 / PyroWave · 局域网串流") },
                                leadingContent = { Icon(Icons.Default.Lan, null) }, colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                        }
                    }
                }
            }
        }
    }
        }
    }
    if (editorOpen) InstanceEditor(editing, state, model, onDismiss = { editorOpen = false })
    deleting?.let { instance ->
        AlertDialog(onDismissRequest = { deleting = null }, title = { Text("删除实例？") },
            text = { Text("将移除“${instance.name}”及其保存的密钥。") },
            confirmButton = { TextButton(onClick = { model.deleteInstance(instance); deleting = null }) { Text("删除") } },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text("取消") } })
    }
}

@Composable
private fun KeyboardCaptureSetting(state: AppState, model: HamsterViewModel) {
    val context = androidx.compose.ui.platform.LocalContext.current
    fun openAccessibility() {
        context.startActivity(android.content.Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS))
    }
    Card(Modifier.fillMaxWidth(),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
        Column {
            ListItem(
                headlineContent = { Text("无障碍捕获键盘输入") },
                supportingContent = {
                    Text(if (state.accessibilityKeyboard && !state.accessibilityKeyboardAvailable)
                        "请在系统无障碍设置中启用 Hamster 键盘捕获"
                    else "串流时捕获物理键盘，按键行为由键盘映射配置决定")
                },
                leadingContent = { Icon(Icons.Default.Keyboard, null) },
                trailingContent = {
                    Switch(checked = state.accessibilityKeyboard, onCheckedChange = { enabled ->
                        model.accessibilityKeyboard(enabled)
                        if (enabled && !state.accessibilityKeyboardAvailable) openAccessibility()
                    })
                },
                colors = ListItemDefaults.colors(containerColor = Color.Transparent))
            if (state.accessibilityKeyboard && !state.accessibilityKeyboardAvailable) {
                TextButton(onClick = { openAccessibility() }, modifier = Modifier.padding(start = 16.dp, bottom = 8.dp)) {
                    Text("打开无障碍设置")
                }
            }
        }
    }
}

@Composable
private fun <T> DecoderPolicySetting(title: String, selected: T, options: List<T>,
    label: (T) -> String, description: (T) -> String, onSelect: (T) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Card(modifier = Modifier.fillMaxWidth().animateContentSize(animationSpec = tween(durationMillis = 220)),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
        Column {
            Surface(onClick = { expanded = !expanded }, color = Color.Transparent) {
                ListItem(headlineContent = { Text(title) },
                    supportingContent = { Text("${label(selected)} · ${description(selected)}") },
                    leadingContent = { Icon(Icons.Default.Movie, null) },
                    trailingContent = { Icon(if (expanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                        if (expanded) "收起解码优先级" else "展开解码优先级") },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent))
            }
            if (expanded) {
                HorizontalDivider(Modifier.padding(horizontal = 16.dp))
                options.forEach { option ->
                    Surface(onClick = { expanded = false; onSelect(option) }, color = Color.Transparent) {
                        ListItem(
                            headlineContent = { Text(label(option)) },
                            supportingContent = { Text(description(option)) },
                            leadingContent = { RadioButton(selected = selected == option, onClick = null) },
                            colors = ListItemDefaults.colors(containerColor = Color.Transparent))
                    }
                }
            }
        }
    }
}

@Composable
private fun PredictiveBackSurface(enabled: Boolean, onBack: () -> Unit, modifier: Modifier = Modifier,
    content: @Composable () -> Unit) {
    val progress = remember { Animatable(0f) }
    var edge by remember { mutableIntStateOf(0) }
    PredictiveBackHandler(enabled) { events ->
        try {
            events.collect { event ->
                edge = event.swipeEdge
                progress.snapTo(event.progress)
            }
            onBack()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } finally {
            withContext(NonCancellable) { progress.animateTo(0f, tween(180)) }
        }
    }
    Box(modifier.fillMaxSize().graphicsLayer {
        val fraction = progress.value
        scaleX = 1f - fraction * 0.06f
        scaleY = 1f - fraction * 0.06f
        translationX = (if (edge == 0) 1 else -1) * size.width * 0.08f * fraction
        alpha = 1f - fraction * 0.15f
    }) { content() }
}

@Composable
private fun SectionLabel(text: String) {
    Text(text, Modifier.padding(horizontal = 4.dp, vertical = 8.dp), style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun InstanceEditor(instance: SavedInstance?, state: AppState, model: HamsterViewModel, onDismiss: () -> Unit) {
    var name by remember { mutableStateOf(instance?.name ?: "") }
    var settings by remember { mutableStateOf(instance?.settings ?: state.settings.copy(endpoint = "")) }
    var key by remember { mutableStateOf(instance?.let(model::instanceKey) ?: "") }
    var showKey by remember { mutableStateOf(false) }
    var advanced by remember { mutableStateOf(false) }
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).imePadding().padding(horizontal = 24.dp)
            .padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Text(if (instance == null) "创建实例" else "编辑实例", style = MaterialTheme.typography.titleLarge)
            OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), label = { Text("实例名称") }, singleLine = true)
            OutlinedTextField(settings.endpoint, { settings = settings.copy(endpoint = it) }, Modifier.fillMaxWidth(),
                label = { Text("主机地址") }, placeholder = { Text("192.168.1.100:24800") }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri))
            TextButton(onClick = model::scan, enabled = !state.scanning) {
                if (state.scanning) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                else Icon(Icons.Default.Search, null, Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp)); Text(if (state.scanning) "正在查找主机…" else "查找局域网主机")
            }
            state.hosts.forEach { host ->
                OutlinedCard(onClick = { settings = settings.copy(endpoint = host.endpoint); if (name.isBlank()) name = host.name },
                    modifier = Modifier.fillMaxWidth()) {
                    ListItem(headlineContent = { Text(host.name) }, supportingContent = { Text(host.endpoint) },
                        leadingContent = { Icon(Icons.Default.Computer, null) })
                }
            }
            OutlinedTextField(key, { key = it }, Modifier.fillMaxWidth(), label = { Text("共享密钥") }, singleLine = true,
                supportingText = { Text("wheel.key 中的 64 位十六进制密钥，加密保存在本机。") },
                visualTransformation = if (showKey) androidx.compose.ui.text.input.VisualTransformation.None else PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                trailingIcon = { IconButton(onClick = { showKey = !showKey }) {
                    Icon(if (showKey) Icons.Default.VisibilityOff else Icons.Default.Visibility, if (showKey) "隐藏密钥" else "显示密钥")
                } })
            HorizontalDivider()
            TextButton(onClick = { advanced = !advanced }, modifier = Modifier.fillMaxWidth()) {
                Text("高级串流预设", Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.Start)
                Icon(if (advanced) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                    contentDescription = if (advanced) "收起" else "展开")
            }
            if (advanced) ProfileControls(settings, { settings = it }, model)
            Button(onClick = { if (model.saveInstance(instance?.id, name, settings, key)) onDismiss() },
                modifier = Modifier.fillMaxWidth(), enabled = name.isNotBlank() && settings.endpoint.isNotBlank() && Regex("[0-9a-fA-F]{64}").matches(key.trim()) && settings.validationError() == null) {
                Text("保存")
            }
        }
    }
}

@Composable
private fun ProfileControls(settings: ConnectionSettings, onChange: (ConnectionSettings) -> Unit, model: HamsterViewModel) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        StreamOption("强制使用预设", settings.strictPreset) { onChange(settings.copy(strictPreset = it)) }
        Text("不允许回退，不符合预设时连接失败。", style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text("音频编码", style = MaterialTheme.typography.labelLarge)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(settings.audioCodec == "opus", { onChange(settings.withAudioCodec("opus")) }, { Text("Opus") })
            FilterChip(settings.audioCodec == "pcm_s16_le", { onChange(settings.withAudioCodec("pcm_s16_le")) }, { Text("PCM S16LE") })
        }
        Text("音频采样率", style = MaterialTheme.typography.labelLarge)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(8000, 12000, 16000, 24000, 44100, 48000, 96000).forEach { rate ->
                FilterChip(settings.sampleRate == rate, { onChange(settings.copy(sampleRate = rate)) },
                    { Text("${rate / 1000.0} kHz") }, enabled = settings.audioCodec != "opus" || rate == 48000)
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(settings.channels == 1, { onChange(settings.copy(channels = 1)) }, { Text("单声道") })
            FilterChip(settings.channels == 2, { onChange(settings.copy(channels = 2)) }, { Text("双声道") })
        }
        Text("视频编码", style = MaterialTheme.typography.labelLarge)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(settings.codec == "hevc", { onChange(settings.withCodec("hevc")) }, { Text("HEVC") }, enabled = model.hevcSupported)
            FilterChip(settings.codec == "av1", { onChange(settings.withCodec("av1")) }, { Text("AV1") }, enabled = model.av1Supported)
            FilterChip(settings.codec == "pyro_wave", { onChange(settings.withCodec("pyro_wave")) }, { Text("PyroWave") })
        }

        Text("推荐码率 ${ConnectionSettings.recommendedBitrateKbps(settings.codec) / 1000} Mbps，选择编码后可单独调整。",
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text("传输加密 · ChaCha20-Poly1305", style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text("分辨率", style = MaterialTheme.typography.labelLarge)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(1280 to 720, 1920 to 1080, 2560 to 1440, 3840 to 2160, 7680 to 4320).forEach { (width, height) ->
                FilterChip(settings.width == width && settings.height == height,
                    { onChange(settings.copy(width = width, height = height)) }, { Text("${height}p") })
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            NumericOption("宽度", settings.width, { onChange(settings.copy(width = it)) }, Modifier.weight(1f))
            NumericOption("高度", settings.height, { onChange(settings.copy(height = it)) }, Modifier.weight(1f))
        }
        Text("帧率", style = MaterialTheme.typography.labelLarge)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(30, 60, 90, 120, 144, 165, 240).forEach { fps ->
                FilterChip(settings.fps == fps, { onChange(settings.copy(fps = fps)) }, { Text("$fps") })
            }
        }
        NumericOption("帧率（fps）", settings.fps, { onChange(settings.copy(fps = it)) })
        Text("码率 · ${settings.bitrateKbps / 1000.0} Mbps", style = MaterialTheme.typography.labelLarge)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(15, 20, 50, 100, 200, 300, 500).forEach { mbps ->
                FilterChip(settings.bitrateKbps == mbps * 1000, { onChange(settings.copy(bitrateKbps = mbps * 1000)) }, { Text("$mbps Mbps") })
            }
        }
        NumericOption("码率（kbps）", settings.bitrateKbps, { onChange(settings.copy(bitrateKbps = it)) })
        HorizontalDivider()
        Text("输入与转发权限", style = MaterialTheme.typography.labelLarge)
        StreamOption("键盘", settings.keyboard) { onChange(settings.copy(keyboard = it)) }
        StreamOption("鼠标", settings.mouse) { onChange(settings.copy(mouse = it)) }
        StreamOption("触控板", settings.touchpad) { onChange(settings.copy(touchpad = it)) }
        StreamOption("触屏", settings.touchscreen) { onChange(settings.copy(touchscreen = it)) }
        StreamOption("USB 外设", settings.usb) { onChange(settings.copy(usb = it)) }
        StreamOption("麦克风", settings.microphone) { onChange(settings.copy(microphone = it)) }
        HorizontalDivider()
        Text("隐私保护", style = MaterialTheme.typography.labelLarge)
        StreamOption("受控端黑屏", settings.blackScreen) { onChange(settings.copy(blackScreen = it)) }
        StreamOption("受控端本地静音", settings.muteLocalAudio) { onChange(settings.copy(muteLocalAudio = it)) }
        settings.validationError()?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
    }
}

@Composable
private fun StreamOption(label: String, enabled: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween) {
        Text(label)
        Switch(checked = enabled, onCheckedChange = change)
    }
}

@Composable
private fun NumericOption(label: String, value: Int, onChange: (Int) -> Unit, modifier: Modifier = Modifier) {
    OutlinedTextField(if (value == 0) "" else value.toString(), { text ->
        if (text.length <= 9 && text.all(Char::isDigit)) onChange(text.toIntOrNull() ?: 0)
    }, modifier.fillMaxWidth(), label = { Text(label) }, singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
}

@Composable
private fun StreamScreen(state: AppState, model: HamsterViewModel) {
    val view = LocalView.current
    var toolsOpen by rememberSaveable { mutableStateOf(false) }
    var keyboardOpen by remember { mutableStateOf(false) }
    var extraKeysOpen by remember { mutableStateOf(false) }
    val toolsProgress = remember { Animatable(0f) }
    LaunchedEffect(toolsOpen) { toolsProgress.animateTo(if (toolsOpen) 1f else 0f, tween(240)) }
    PredictiveBackHandler {
        val wasOpen = toolsOpen
        try {
            it.collect { event -> toolsProgress.snapTo(if (wasOpen) 1f - event.progress else event.progress) }
            toolsOpen = !wasOpen
        } catch (cancelled: CancellationException) {
            withContext(NonCancellable) { toolsProgress.animateTo(if (wasOpen) 1f else 0f, tween(180)) }
            throw cancelled
        }
    }
    DisposableEffect(view) { view.keepScreenOn = true; onDispose { view.keepScreenOn = false } }

    if (extraKeysOpen) ExtraKeysDialog(
        enabled = state.format?.keyboard == true,
        send = { usages ->
            usages.forEach { model.imeKey(it, true) }
            usages.asReversed().forEach { model.imeKey(it, false) }
        },
        dismiss = { extraKeysOpen = false })
    val panelWidth = 320.dp
    val panelWidthPx = with(LocalDensity.current) { panelWidth.toPx() }
    BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black).clipToBounds(), contentAlignment = Alignment.Center) {
        val ratio = state.format?.let { it.width.toFloat() / it.height } ?: (16f / 9f)
        val player = if (maxWidth / maxHeight > ratio) Modifier.fillMaxHeight().aspectRatio(ratio)
            else Modifier.fillMaxWidth().aspectRatio(ratio)
        StreamSurface(player, model, state.format != null && !toolsOpen && !keyboardOpen && !extraKeysOpen && toolsProgress.value == 0f)
        if (keyboardOpen) AndroidView(
            modifier = Modifier.size(1.dp),
            factory = { context -> StreamImeView(context, model::sendKeyboardText, model::imeKey) { keyboardOpen = false } },
            onRelease = { it.closeKeyboard() })
        if (state.format == null) CircularProgressIndicator(color = MaterialTheme.colorScheme.primary)
        if (toolsProgress.value > 0f || toolsOpen) {
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.32f * toolsProgress.value))
                .clickable { toolsOpen = false })
            Surface(Modifier.align(Alignment.CenterEnd).width(panelWidth).fillMaxHeight()
                .offset { IntOffset(((1f - toolsProgress.value) * panelWidthPx).roundToInt(), 0) },
                color = MaterialTheme.colorScheme.surfaceContainer, shadowElevation = 8.dp) {
                Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing).padding(20.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
                        verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text("串流信息", Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                        IconButton(onClick = { toolsOpen = false }) { Icon(Icons.Default.Close, "隐藏串流信息") }
                    }
                    Text(state.activeName, style = MaterialTheme.typography.titleMedium)
                    Text(if (state.format == null) "正在连接…" else "正在串流", style = MaterialTheme.typography.bodySmall)
                    state.format?.let { format ->
                        Text("${format.width} × ${format.height} · ${format.fps} 帧 · ${format.codec.uppercase()}",
                            style = MaterialTheme.typography.bodyMedium)
                        Text("${format.bitrateKbps / 1000.0} Mbps · ChaCha20-Poly1305", style = MaterialTheme.typography.bodySmall)
                        Text("${if (format.audioCodec == "opus") "Opus" else "PCM S16LE"} · ${format.sampleRate / 1000.0} kHz · ${if (format.channels == 1) "单声道" else "双声道"}",
                            style = MaterialTheme.typography.bodySmall)
                        HorizontalDivider()
                        listOf("键盘" to format.keyboard, "鼠标" to format.mouse,
                            "触控板" to format.touchpad, "触屏" to format.touchscreen,
                            "USB 转发" to format.usb, "麦克风" to format.microphone,
                            "受控端黑屏" to (format.privacy && state.activeSettings.blackScreen),
                            "受控端本地静音" to (format.privacy && state.activeSettings.muteLocalAudio)
                        ).forEach { (label, enabled) ->
                            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                                Text(label, style = MaterialTheme.typography.bodySmall)
                                Text(if (enabled) "开启" else "关闭", style = MaterialTheme.typography.bodySmall,
                                    color = if (enabled) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                        Text("已启用的 USB 设备", style = MaterialTheme.typography.labelLarge)
                        val usbDevices = state.devices.filter { it.enabled }
                        Text(if (!format.usb) "本次连接未开启 USB 转发"
                            else if (usbDevices.isEmpty()) "无"
                            else usbDevices.joinToString("\n") { it.name }, style = MaterialTheme.typography.bodySmall)
                        HorizontalDivider()
                        val metrics = state.metrics
                        Text("${if (metrics?.gpuSubmission == true) "显示提交帧率" else "渲染回调帧率"} · ${metrics?.let { "%.1f fps".format(it.fps) } ?: "等待统计…"}",
                            style = MaterialTheme.typography.bodySmall)
                        Text("${if (metrics?.gpuSubmission == true) "接收→GPU 提交" else "接收→解码输出"} · ${metrics?.latencyMs?.let { "%.1f ms".format(it) } ?: "等待视频帧…"}",
                            style = MaterialTheme.typography.bodySmall)
                        Text("${when (metrics?.captureMeasurement) {
                            "gpu_submission" -> "采集→GPU 提交（估算）"
                            "canvas_post" -> "采集→画面提交（估算）"
                            else -> "采集→渲染回调（估算）"
                        }} · ${metrics?.captureLatencyMs?.let { "%.1f ms".format(it) } ?: "等待时钟采样…"}",
                            style = MaterialTheme.typography.bodySmall)
                        metrics?.clockUncertaintyMs?.let { uncertainty ->
                            Text("时钟误差估计 ±${"%.1f".format(uncertainty)} ms", style = MaterialTheme.typography.bodySmall)
                        }
                        Text("最近一秒统计；回调或提交时间不等于屏幕发光时间", style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                        state.backend?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                        Text("接收 ${state.received} 包 · 重传 ${state.retransmissions} · 过期帧 ${state.expired}",
                            style = MaterialTheme.typography.bodySmall)
                        HorizontalDivider()
                        OutlinedButton({ toolsOpen = false; keyboardOpen = true }, Modifier.fillMaxWidth(), enabled = format.keyboard) {
                            Icon(Icons.Default.Keyboard, null); Spacer(Modifier.width(8.dp)); Text("虚拟键盘")
                        }
                        OutlinedButton({ keyboardOpen = false; extraKeysOpen = true }, Modifier.fillMaxWidth(), enabled = format.keyboard) {
                            Icon(Icons.Default.KeyboardAlt, null); Spacer(Modifier.width(8.dp)); Text("扩展按键")
                        }
                        OutlinedButton(model::keyframe, Modifier.fillMaxWidth()) {
                            Icon(Icons.Default.Refresh, null); Spacer(Modifier.width(8.dp)); Text("刷新画面")
                        }
                    }
                    }
                    HorizontalDivider()
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton({ toolsOpen = false }, Modifier.weight(1f)) { Text("继续全屏") }
                        Button(model::disconnect, Modifier.weight(1f),
                            colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error)) {
                            Text("断开连接")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun StreamSurface(modifier: Modifier, model: HamsterViewModel, connected: Boolean) {
    AndroidView(modifier = modifier, factory = { context ->
        SurfaceView(context).apply {
            holder.addCallback(object : SurfaceHolder.Callback {
                override fun surfaceCreated(holder: SurfaceHolder) { model.surface(holder.surface) }
                override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                override fun surfaceDestroyed(holder: SurfaceHolder) { model.releaseCapture(); model.surface(null) }
            })
        }
    }, onRelease = { model.releaseCapture(); model.surface(null) }, update = { view ->
        if (connected && view.isAttachedToWindow) model.capture(view) else model.releaseCapture()
    })
}
