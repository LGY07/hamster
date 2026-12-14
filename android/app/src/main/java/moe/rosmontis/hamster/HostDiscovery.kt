package moe.rosmontis.hamster

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper

data class Host(val id: String, val name: String, val endpoint: String)

/** NSD uses the Android system mDNS service instead of relying on app raw multicast sockets. */
@Suppress("DEPRECATION")
class HostDiscovery(context: Context, private val hosts: (List<Host>) -> Unit, private val error: (String) -> Unit) {
    private val manager = context.getSystemService(NsdManager::class.java)
    private val wifi = context.applicationContext.getSystemService(WifiManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private var listener: NsdManager.DiscoveryListener? = null
    private var lock: WifiManager.MulticastLock? = null
    private val found = linkedMapOf<String, Host>()
    private val pending = ArrayDeque<NsdServiceInfo>()
    private var resolving = false
    private var generation = 0

    fun start() {
        stop()
        found.clear(); hosts(emptyList())
        val token = generation
        runCatching {
            lock = wifi.createMulticastLock("hamster-discovery").apply { setReferenceCounted(false); acquire() }
            val discovery = object : NsdManager.DiscoveryListener {
                override fun onDiscoveryStarted(type: String) = Unit
                override fun onDiscoveryStopped(type: String) = Unit
                override fun onStartDiscoveryFailed(type: String, code: Int) { main.post { if (token == generation) { stop(); error("局域网发现失败：$code") } } }
                override fun onStopDiscoveryFailed(type: String, code: Int) = Unit
                override fun onServiceFound(service: NsdServiceInfo) { main.post {
                    if (token == generation) { pending.add(service); resolveNext(token) }
                } }
                override fun onServiceLost(service: NsdServiceInfo) { main.post {
                    if (token == generation) { found.remove(service.serviceName); pending.removeAll { it.serviceName == service.serviceName }; hosts(found.values.toList()) }
                } }
            }
            listener = discovery
            manager.discoverServices("_ratstream._udp.", NsdManager.PROTOCOL_DNS_SD, discovery)
            main.postDelayed({ if (token == generation) stop() }, 10_000)
        }.onFailure { stop(); error(it.message ?: "无法启动局域网发现") }
    }
    private fun resolveNext(token: Int) {
        if (token != generation || resolving || pending.isEmpty()) return
        resolving = true
        val service = pending.removeFirst()
        runCatching { manager.resolveService(service, object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, code: Int) { main.post {
                if (token == generation) { resolving = false; resolveNext(token) }
            } }
            override fun onServiceResolved(info: NsdServiceInfo) { main.post {
                if (token == generation) {
                    val version = info.attributes["version"]?.toString(Charsets.UTF_8)
                    val encryption = info.attributes["encryption"]?.toString(Charsets.UTF_8)
                    val address = info.host?.hostAddress
                    if (version == "1" && encryption?.split(',')?.contains("chacha20_poly1305") == true && address != null && info.port > 0) {
                        val endpoint = if (address.contains(':')) "[$address]:${info.port}" else "$address:${info.port}"
                        found[info.serviceName] = Host(info.serviceName, info.serviceName, endpoint)
                        hosts(found.values.toList())
                    }
                    resolving = false; resolveNext(token)
                }
            } }
        }) }.onFailure { resolving = false; resolveNext(token) }
    }
    fun stop() {
        generation++
        listener?.let { runCatching { manager.stopServiceDiscovery(it) } }; listener = null
        lock?.let { if (it.isHeld) it.release() }; lock = null
        pending.clear(); resolving = false
    }
}
