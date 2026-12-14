package moe.rosmontis.hamster

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

data class SavedInstance(val id: String, val name: String, val settings: ConnectionSettings, val encryptedKey: String)

/** Preferences contain only AES-GCM ciphertext; the wrapping key stays in Android Keystore. */
class InstanceStore(context: Context, private val alias: String = "hamster.instance-keys", preferenceName: String = "instances") {
    private val preferences = context.getSharedPreferences(preferenceName, Context.MODE_PRIVATE)
    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
        }.generateKey()
    }
    fun encrypt(value: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        return Base64.encodeToString(cipher.iv + cipher.doFinal(value.toByteArray(Charsets.UTF_8)), Base64.NO_WRAP)
    }
    fun decrypt(value: String): String {
        val bytes = Base64.decode(value, Base64.NO_WRAP)
        require(bytes.size >= 28)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes.copyOfRange(0, 12)))
        return String(cipher.doFinal(bytes.copyOfRange(12, bytes.size)), Charsets.UTF_8)
    }
    fun load(legacyAdvanced: TransportSettings = TransportSettings()): List<SavedInstance> {
        val json = preferences.getString("saved", "[]") ?: "[]"
        val instances = decode(json, legacyAdvanced)
        val entries = JSONArray(json)
        if ((0 until entries.length()).any { !entries.getJSONObject(it).getJSONObject("settings").has("transport") }) {
            save(instances)
        }
        return instances
    }
    fun save(instances: List<SavedInstance>) {
        check(preferences.edit().putString("saved", encode(instances)).commit()) { "无法保存实例" }
    }
    companion object {
        internal fun encode(instances: List<SavedInstance>): String = JSONArray().apply {
            instances.forEach { instance -> put(JSONObject().apply {
                put("id", instance.id); put("name", instance.name); put("key", instance.encryptedKey)
                put("settings", JSONObject(instance.settings.request()))
            }) }
        }.toString()
        internal fun decode(json: String, legacyAdvanced: TransportSettings = TransportSettings()): List<SavedInstance> {
            val array = JSONArray(json)
            return (0 until array.length()).map { index ->
                val entry = array.getJSONObject(index)
                val settings = entry.getJSONObject("settings")
                SavedInstance(entry.getString("id"), entry.getString("name"),
                    ConnectionSettings.fromJson(settings).let {
                        if (settings.has("transport") || settings.has("stream")) it else it.copy(advanced = legacyAdvanced)
                    }, entry.getString("key"))
            }
        }
    }
}
