package dev.andromon.core

import java.net.InetSocketAddress
import java.net.Socket
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import javax.net.ssl.X509TrustManager

object PinnedTls {
    data class Connection(val socket: SSLSocket, val publicKey: ByteArray)

    fun connect(endpoint: Endpoint, expectedKey: ByteArray?, register: (Socket) -> Unit): Connection {
        var peerKey: ByteArray? = null
        val manager = object : X509TrustManager {
            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
            override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) = throw CertificateException("Клиентский сертификат не ожидается")
            override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
                if (chain.isEmpty()) throw CertificateException("Нет сертификата компьютера")
                chain[0].checkValidity()
                val key = chain[0].publicKey.encoded ?: throw CertificateException("Нет открытого ключа компьютера")
                if (expectedKey != null && !MessageDigest.isEqual(expectedKey, key)) {
                    throw CertificateException("Ключ компьютера изменился. Доверие нужно удалить вручную перед новым сопряжением.")
                }
                // A new key remains provisional until this same TLS connection completes PIN pairing.
                peerKey = key
            }
        }
        val context = SSLContext.getInstance("TLS").apply { init(null, arrayOf<TrustManager>(manager), SecureRandom()) }
        val raw = Socket()
        register(raw)
        try {
            endpoint.localAddress?.let { raw.bind(InetSocketAddress(it, 0)) }
            raw.connect(InetSocketAddress(endpoint.address, endpoint.port), 3000)
            val socket = context.socketFactory.createSocket(raw, endpoint.address, endpoint.port, true) as SSLSocket
            register(socket)
            socket.tcpNoDelay = true
            socket.soTimeout = 5000
            socket.receiveBufferSize = 512 * 1024
            socket.enabledProtocols = socket.supportedProtocols.filter { it == "TLSv1.3" || it == "TLSv1.2" }.toTypedArray()
            socket.startHandshake()
            return Connection(socket, peerKey ?: throw CertificateException("Ключ компьютера не проверен"))
        } catch (error: Exception) {
            raw.close()
            throw error
        }
    }
}
