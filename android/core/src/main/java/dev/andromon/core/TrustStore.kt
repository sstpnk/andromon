package dev.andromon.core

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONObject
import java.io.IOException
import java.security.KeyStore
import java.security.SecureRandom
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

class TrustStore(context: Context) {
    private val preferences = context.getSharedPreferences("andromon_trust", Context.MODE_PRIVATE)
    private val alias = "andromon.tokens.v1"
    val clientId: String = preferences.getString("client_id", null) ?: ByteArray(8).also {
        SecureRandom().nextBytes(it)
    }.joinToString("") { "%02x".format(it) }.also {
        check(preferences.edit().putString("client_id", it).commit())
    }

    data class Entry(val hostId: String, val key: ByteArray, val token: String) {
        fun matches(id: String, publicKey: ByteArray) = hostId == id && MessageDigest.isEqual(key, publicKey)
    }

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
        }.generateKey()
    }

    @Synchronized fun load(endpoint: Endpoint): Entry? {
        val encoded = preferences.getString("host:$endpoint", null) ?: return null
        return decode(encoded)
    }

    private fun decode(encoded: String): Entry {
        val bytes = Base64.decode(encoded, Base64.NO_WRAP)
        if (bytes.size < 29) throw IOException("Хранилище доверия повреждено")
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes.copyOfRange(0, 12)))
        val json = JSONObject(String(cipher.doFinal(bytes.copyOfRange(12, bytes.size)), Charsets.UTF_8))
        return Entry(json.getString("host_id"), Base64.decode(json.getString("key"), Base64.NO_WRAP), json.getString("token"))
    }

    @Synchronized fun find(endpoint: Endpoint, hostId: String, publicKey: ByteArray): Entry? {
        if (preferences.getBoolean("pair_again:$endpoint", false)) return null
        for (name in preferences.all.keys.filter { it.startsWith("host:") }) {
            val known = decode(preferences.getString(name, null) ?: continue)
            if (known.matches(hostId, publicKey)) return known
        }
        return null
    }

    @Synchronized fun forHost(hostId: String): Entry? {
        for (name in preferences.all.keys.filter { it.startsWith("host:") }) {
            val known = decode(preferences.getString(name, null) ?: continue)
            if (known.hostId == hostId) return known
        }
        return null
    }

    @Synchronized fun save(endpoint: Endpoint, entry: Entry) {
        val json = JSONObject().put("host_id", entry.hostId)
            .put("key", Base64.encodeToString(entry.key, Base64.NO_WRAP)).put("token", entry.token)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        val encrypted = cipher.iv + cipher.doFinal(json.toString().toByteArray(Charsets.UTF_8))
        if (!preferences.edit().putString("host:$endpoint", Base64.encodeToString(encrypted, Base64.NO_WRAP)).remove("pair_again:$endpoint").commit()) {
            throw IOException("Не удалось сохранить доверие к компьютеру")
        }
    }

    @Synchronized fun remove(endpoint: Endpoint) {
        val known = load(endpoint)
        val edit = preferences.edit().remove("host:$endpoint").putBoolean("pair_again:$endpoint", true)
        if (known != null) for (name in preferences.all.keys.filter { it.startsWith("host:") }) {
            val entry = decode(preferences.getString(name, null) ?: continue)
            if (entry.matches(known.hostId, known.key)) edit.remove(name)
        }
        if (!edit.commit()) throw IOException("Не удалось удалить доверие")
    }
}
