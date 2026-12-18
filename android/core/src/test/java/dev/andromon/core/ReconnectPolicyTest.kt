package dev.andromon.core

import java.io.EOFException
import java.io.IOException
import java.net.ConnectException
import java.net.SocketTimeoutException
import java.security.cert.CertificateException
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLException
import javax.net.ssl.SSLProtocolException
import org.junit.Assert.*
import org.junit.Test

class ReconnectPolicyTest {
    @Test fun retriesNetworkAndTemporaryHostFailures() {
        for (failure in listOf(ConnectException(), SocketTimeoutException(), EOFException(), NetworkRouteException("no USB"),
            HostRejectedException("E_BUSY", "busy"), HostRejectedException("E_NOT_READY", "starting"))) {
            assertTrue(ReconnectPolicy.retryable(failure))
        }
        assertTrue(ReconnectPolicy.retryable(IOException("stalled", SocketTimeoutException())))
    }
    @Test fun neverRetriesLostTrustOrChangedKeys() {
        assertFalse(ReconnectPolicy.retryable(TrustRequiredException("revoked")))
        assertFalse(ReconnectPolicy.retryable(HostRejectedException("E_AUTH", "revoked")))
        val changedKey = SSLHandshakeException("changed key").apply { initCause(CertificateException("different key")) }
        assertFalse(ReconnectPolicy.retryable(changedKey))
        assertFalse(ReconnectPolicy.retryable(IOException("invalid video")))
    }
    @Test fun retriesBareConscryptTransportFailuresButPreservesTlsRejections() {
        val reset = SSLException("Read error: I/O error during system call, Connection reset by peer")
        assertTrue(ReconnectPolicy.retryable(reset))
        assertTrue(ReconnectPolicy.retryable(IOException("media stopped", reset)))
        assertFalse(ReconnectPolicy.retryable(SSLHandshakeException("protocol negotiation failed")))
        assertFalse(ReconnectPolicy.retryable(SSLProtocolException("invalid TLS protocol")))
        assertFalse(ReconnectPolicy.retryable(SSLException("wrapped handshake", SSLHandshakeException("protocol negotiation failed"))))
        assertTrue(ReconnectPolicy.retryable(SSLHandshakeException("connection interrupted").apply { initCause(SocketTimeoutException()) }))
        assertFalse(ReconnectPolicy.retryable(SSLException("certificate rejected", CertificateException("changed key"))))
        assertFalse(ReconnectPolicy.retryable(SSLException("trust lost", TrustRequiredException("revoked"))))
    }
    @Test fun retryDelayIsBounded() {
        assertEquals(500L, ReconnectPolicy.delayMillis(0))
        assertEquals(10000L, ReconnectPolicy.delayMillis(500))
    }
}
