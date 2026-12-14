package moe.rosmontis.hamster

import org.json.JSONObject

/** Device-local transport policy, applied on the next connection. */
data class AdvancedStreamSettings(
    val fecGroupSize: Int = 0,
    val fecParityShards: Int = 2,
    val bandwidthProbe: Boolean = true,
    val probeQueueBudgetMs: Int = 5,
    val probeIntervalMs: Int = 1000,
    val reassemblyTimeoutMs: Int = 150,
    val cdgEnabled: Boolean = false,
    val initialRttMs: Int = 20,
    val initialWindowPackets: Int = 10,
    val delayGradientMs: Int = 2,
    val delayBackoffIntervalMs: Int = 500,
    val delayProbabilityFactor: Double = 18.0,
    val delayBackoffMultiplier: Double = 0.7071067811865476,
    val lossBackoffMultiplier: Double = 0.5,
    val rttSmoothingMs: Int = 100,
) {
    fun validationError(): String? = when {
        fecParityShards !in 1..8 -> "RS 校验分片数须为 1–8"
        fecGroupSize != 0 && fecGroupSize !in 4..32 -> "FEC 分组须为 0（关闭）或 4–32"
        probeQueueBudgetMs !in 1..20 -> "探测排队预算须为 1–20 ms"
        probeIntervalMs !in 200..60000 -> "探测间隔须为 200–60000 ms"
        reassemblyTimeoutMs !in 1..10000 -> "重组超时须为 1–10000 ms"
        initialRttMs !in 1..5000 -> "初始 RTT 须为 1–5000 ms"
        initialWindowPackets !in 2..8192 -> "初始窗口须为 2–8192 包"
        delayGradientMs !in 1..1000 -> "延迟梯度门槛须为 1–1000 ms"
        delayBackoffIntervalMs !in 1..60000 -> "退让间隔须为 1–60000 ms"
        !delayProbabilityFactor.isFinite() || delayProbabilityFactor !in 0.001..1000.0 -> "概率系数须为 0.001–1000"
        !delayBackoffMultiplier.isFinite() || delayBackoffMultiplier < 0.01 || delayBackoffMultiplier >= 1.0 -> "延迟退让乘数须 ≥ 0.01 且 < 1"
        !lossBackoffMultiplier.isFinite() || lossBackoffMultiplier < 0.01 || lossBackoffMultiplier >= 1.0 -> "丢包退让乘数须 ≥ 0.01 且 < 1"
        rttSmoothingMs !in 1..60000 -> "RTT 平滑时间须为 1–60000 ms"
        else -> null
    }
    fun json(): JSONObject = JSONObject().put("fec_group_size", fecGroupSize).put("fec_parity_shards", fecParityShards).put("reassembly_timeout_ms", reassemblyTimeoutMs)
        .put("cdg_enabled", cdgEnabled)
        .put("cdg", JSONObject().put("initial_rtt_ms", initialRttMs)
            .put("initial_window_packets", initialWindowPackets).put("delay_gradient_ms", delayGradientMs)
            .put("delay_backoff_interval_ms", delayBackoffIntervalMs).put("delay_probability_factor", delayProbabilityFactor)
            .put("delay_backoff_multiplier", delayBackoffMultiplier).put("loss_backoff_multiplier", lossBackoffMultiplier)
            .put("rtt_smoothing_ms", rttSmoothingMs).put("bandwidth_probe", bandwidthProbe)
            .put("probe_queue_budget_ms", probeQueueBudgetMs).put("probe_interval_ms", probeIntervalMs))
    fun directionJson(): JSONObject = JSONObject().put("reassembly_timeout_ms", reassemblyTimeoutMs)
        .put("congestion", if (cdgEnabled) "cdg" else "off")
        .put("fec", if (fecGroupSize == 0) "off" else
            JSONObject().put("rs", JSONObject().put("data_shards", fecGroupSize).put("parity_shards", fecParityShards)))
        .put("cdg", json().getJSONObject("cdg"))
    companion object {
        fun fromJson(json: JSONObject): AdvancedStreamSettings {
            val c = json.optJSONObject("cdg") ?: JSONObject()
            return AdvancedStreamSettings(json.optInt("fec_group_size", 0), json.optInt("fec_parity_shards", 2), c.optBoolean("bandwidth_probe", true),
                c.optInt("probe_queue_budget_ms", 5), c.optInt("probe_interval_ms", 1000), json.optInt("reassembly_timeout_ms", 150), json.optBoolean("cdg_enabled", false),
                c.optInt("initial_rtt_ms", 20), c.optInt("initial_window_packets", 10), c.optInt("delay_gradient_ms", 2),
                c.optInt("delay_backoff_interval_ms", 500), c.optDouble("delay_probability_factor", 18.0),
                c.optDouble("delay_backoff_multiplier", 0.7071067811865476), c.optDouble("loss_backoff_multiplier", 0.5),
                c.optInt("rtt_smoothing_ms", 100))
        }
    }
}

/** Per-instance, controller-selected session policy. */
data class TransportSettings(
    val downlink: AdvancedStreamSettings = AdvancedStreamSettings(cdgEnabled = true),
    val uplink: AdvancedStreamSettings = AdvancedStreamSettings(),
) {
    fun validationError(): String? = downlink.validationError() ?: uplink.validationError()
    fun json(): JSONObject = JSONObject().put("downlink", downlink.directionJson()).put("uplink", uplink.directionJson())
    companion object {
        fun fromJson(json: JSONObject): TransportSettings {
            fun direction(name: String, cdg: Boolean): AdvancedStreamSettings {
                val d = json.optJSONObject(name) ?: return AdvancedStreamSettings(cdgEnabled = cdg)
                val fec = d.optJSONObject("fec")?.optJSONObject("rs")
                return AdvancedStreamSettings.fromJson(JSONObject(d.toString()).put("cdg_enabled", d.optString("congestion", if (cdg) "cdg" else "off") == "cdg")
                    .put("fec_group_size", fec?.optInt("data_shards", 8) ?: 0)
                    .put("fec_parity_shards", fec?.optInt("parity_shards", 2) ?: 2))
            }
            return TransportSettings(direction("downlink", true), direction("uplink", false))
        }
        fun legacy(value: AdvancedStreamSettings): TransportSettings = TransportSettings(
            downlink = AdvancedStreamSettings(cdgEnabled = true, reassemblyTimeoutMs = value.reassemblyTimeoutMs),
            uplink = value.copy(fecGroupSize = 0))
    }
}
