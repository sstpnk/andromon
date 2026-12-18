package dev.andromon.core

import java.io.EOFException
import java.io.IOException
import java.net.SocketException
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.security.cert.CertificateException
import javax.net.ssl.SSLException
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLProtocolException

class NetworkRouteException(message: String) : IOException(message)
class HostRejectedException(val code: String, message: String) : IOException(message)
class TrustRequiredException(message: String) : IOException(message)

object ReconnectPolicy {
    fun delayMillis(attempt: Int) = longArrayOf(500, 1000, 2000, 5000, 10000)[attempt.coerceIn(0, 4)]
    fun retryable(error: Throwable): Boolean {
        val chain = generateSequence(error) { it.cause }.take(8).toList()
        if (chain.any { it is CertificateException || it is TrustRequiredException }) return false
        if (error is HostRejectedException) return error.code in listOf("E_BUSY", "E_NOT_READY", "E_NODEV")
        if (chain.any { it is SocketException || it is SocketTimeoutException || it is EOFException ||
                it is UnknownHostException || it is NetworkRouteException }) return true
        if (chain.any { it is SSLHandshakeException || it is SSLProtocolException }) return false
        // Conscrypt can report a failed read/write as a bare SSLException with no socket cause.
        return chain.any { it.javaClass == SSLException::class.java }
    }
}
