package dev.andromon.core

/** Use MediaCodec's render timestamp; callback delivery may be delayed or batched. */
internal object RenderTiming {
    fun latencyMs(queuedNs: Long, renderedNs: Long): Long? =
        if (queuedNs < 0 || renderedNs < queuedNs) null else ((renderedNs - queuedNs) / 1_000_000).coerceAtMost(10000)
}
