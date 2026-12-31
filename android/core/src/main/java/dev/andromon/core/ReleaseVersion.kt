package dev.andromon.core

import org.json.JSONObject
import java.io.IOException

/** Only stable three-component release tags participate in update comparisons. */
data class ReleaseVersion(val major: Int, val minor: Int, val patch: Int) : Comparable<ReleaseVersion> {
    override fun compareTo(other: ReleaseVersion): Int = compareValuesBy(this, other, { it.major }, { it.minor }, { it.patch })
    override fun toString() = "$major.$minor.$patch"
    companion object {
        fun parse(value: String): ReleaseVersion? {
            if (!Regex("v?[0-9]{1,9}\\.[0-9]{1,9}\\.[0-9]{1,9}").matches(value)) return null
            val parts = value.removePrefix("v").split('.').map { it.toIntOrNull() ?: return null }
            return ReleaseVersion(parts[0], parts[1], parts[2])
        }
        fun fromRelease(json: String): ReleaseVersion {
            val release = JSONObject(json)
            if (release.getBoolean("draft") || release.getBoolean("prerelease")) throw IOException("GitHub не вернул стабильный релиз.")
            return parse(release.getString("tag_name")) ?: throw IOException("GitHub вернул неподдерживаемый номер версии.")
        }
    }
}
