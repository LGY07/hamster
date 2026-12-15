package moe.rosmontis.hamster

import org.json.JSONObject

/** Device-local transport policy, applied on the next connection. */
data class AdvancedStreamSettings(
    val fecGroupSize: Int = 0,
    val fecParityShards: Int = 2,
    val bandwidthProbe: Boolean = true,
    val reassemblyTimeoutMs: Int = 150,
    val gccEnabled: Boolean = false,
    val initialRttMs: Int = 20,
    val initialWindowPackets: Int = 10,
) {
    fun validationError(): String? = when {
        fecParityShards !in 1..8 -> "RS 校验分片数须为 1–8"
        fecGroupSize != 0 && fecGroupSize !in 4..32 -> "FEC 分组须为 0（关闭）或 4–32"
        reassemblyTimeoutMs !in 1..10000 -> "重组超时须为 1–10000 ms"
        initialRttMs !in 1..5000 -> "初始 RTT 须为 1–5000 ms"
        initialWindowPackets !in 2..8192 -> "初始窗口须为 2–8192 包"
        else -> null
    }
    fun json(): JSONObject = JSONObject().put("fec_group_size", fecGroupSize).put("fec_parity_shards", fecParityShards)
        .put("reassembly_timeout_ms", reassemblyTimeoutMs).put("gcc_enabled", gccEnabled)
        .put("gcc", JSONObject().put("initial_rtt_ms", initialRttMs)
            .put("initial_window_packets", initialWindowPackets).put("bandwidth_probe", bandwidthProbe))
    fun directionJson(): JSONObject = JSONObject().put("reassembly_timeout_ms", reassemblyTimeoutMs)
        .put("congestion", if (gccEnabled) "gcc" else "off")
        .put("fec", if (fecGroupSize == 0) "off" else
            JSONObject().put("rs", JSONObject().put("data_shards", fecGroupSize).put("parity_shards", fecParityShards)))
        .put("gcc", json().getJSONObject("gcc"))
    companion object {
        fun fromJson(json: JSONObject): AdvancedStreamSettings {
            val c = json.optJSONObject("gcc") ?: json.optJSONObject("cdg") ?: JSONObject()
            return AdvancedStreamSettings(
                fecGroupSize = json.optInt("fec_group_size", 0),
                fecParityShards = json.optInt("fec_parity_shards", 2),
                bandwidthProbe = c.optBoolean("bandwidth_probe", true),
                reassemblyTimeoutMs = json.optInt("reassembly_timeout_ms", 150),
                gccEnabled = json.optBoolean("gcc_enabled", json.optBoolean("cdg_enabled", false)),
                initialRttMs = c.optInt("initial_rtt_ms", 20),
                initialWindowPackets = c.optInt("initial_window_packets", 10))
        }
    }
}

/** Per-instance, controller-selected session policy. */
data class TransportSettings(
    val downlink: AdvancedStreamSettings = AdvancedStreamSettings(gccEnabled = true),
    val uplink: AdvancedStreamSettings = AdvancedStreamSettings(),
) {
    fun validationError(): String? = downlink.validationError() ?: uplink.validationError()
    fun json(): JSONObject = JSONObject().put("downlink", downlink.directionJson()).put("uplink", uplink.directionJson())
    companion object {
        fun fromJson(json: JSONObject): TransportSettings {
            fun direction(name: String, gcc: Boolean): AdvancedStreamSettings {
                val d = json.optJSONObject(name) ?: return AdvancedStreamSettings(gccEnabled = gcc)
                val fec = d.optJSONObject("fec")?.optJSONObject("rs")
                return AdvancedStreamSettings.fromJson(JSONObject(d.toString()).put("gcc_enabled", d.optString("congestion", if (gcc) "gcc" else "off") in setOf("gcc", "cdg"))
                    .put("fec_group_size", fec?.optInt("data_shards", 8) ?: 0)
                    .put("fec_parity_shards", fec?.optInt("parity_shards", 2) ?: 2))
            }
            return TransportSettings(direction("downlink", true), direction("uplink", false))
        }
        fun legacy(value: AdvancedStreamSettings): TransportSettings = TransportSettings(
            downlink = AdvancedStreamSettings(gccEnabled = true, reassemblyTimeoutMs = value.reassemblyTimeoutMs),
            uplink = value.copy(fecGroupSize = 0))
    }
}
