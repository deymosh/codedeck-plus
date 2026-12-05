package com.codedeck.plus.ui.session

import java.time.Instant
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZoneOffset
import java.time.format.DateTimeParseException
import kotlin.math.roundToInt
import uniffi.client_ffi.UniffiModelEntry
import uniffi.client_ffi.UniffiUsageData

/** A session's cost as a pill: "$0.42", "<$0.01" below a cent; nothing for
 *  a free (or unpriced) session. */
internal fun sessionCost(usd: Double): String? = when {
    !usd.isFinite() || usd <= 0.0 -> null
    usd < 0.01 -> "<$0.01"
    usd < 100.0 -> "$" + String.format(java.util.Locale.ROOT, "%.2f", usd)
    else -> "$" + String.format(java.util.Locale.ROOT, "%.0f", usd)
}

// --- The model's name in the header: the ctxBox shares a narrow row with
// the cwd, the connection chip and the usage box, so a model the agent has a
// short tag for shows as that tag ("O5", "S4.6") rather than its raw id.

/** `claude-opus-5[1m]` / `claude-opus-5-1m` → `claude-opus-5`: the 1M-ness
 *  is already legible in the context figure beside the tag (`90k/1M`). */
private fun stripContextMarker(id: String): String = id
    .replace(Regex("\\[1m]", RegexOption.IGNORE_CASE), "")
    .replace(Regex("-1m\\b", RegexOption.IGNORE_CASE), "")

/**
 * The header's name for model [id]: the short tag the agent's style gives it
 * ([tags], by model id, matched without a context marker), else the name a
 * model list gives it — its agent's, or a provider profile's, so an OpenCode
 * or gateway id such as `ccr/OpenCode Go/deepseek-v4.1-flash` reads as
 * `deepseek-v4.1-flash`, as in the model picker — else the id without its
 * context marker, which the chip's marquee keeps legible. `?` when the session has no model
 * recorded: honest rather than guessing.
 */
internal fun modelLabel(id: String?, tags: Map<String, String>, lists: List<List<UniffiModelEntry>>): String {
    if (id.isNullOrEmpty()) return "?"
    val base = stripContextMarker(id)
    tags[base]?.let { return it }
    return lists.firstNotNullOfOrNull { list -> list.firstOrNull { it.id == id }?.label?.takeIf { it.isNotBlank() } } ?: base
}

/** The id a model list has for the session's model [id], which an agent
 *  may report with a context marker the list's id does not carry; null
 *  when no list has it. */
internal fun listedModelId(id: String, lists: List<List<UniffiModelEntry>>): String? {
    lists.firstNotNullOfOrNull { list -> list.firstOrNull { it.id == id } }?.let { return it.id }
    val key = stripContextMarker(id)
    return lists.firstNotNullOfOrNull { list -> list.firstOrNull { stripContextMarker(it.id) == key } }?.id
}

// --- Subscription-usage presentation helpers (port of `ui/usageFormat.ts`'s
// header subset).

/** Compact token count: 950 → "950", 84_200 → "84k", 1_240_000 → "1.2M" —
 *  port of `apps/mobile/src/ui/usageFormat.ts`'s `formatTokens`. */
internal fun formatTokens(n: Long): String = when {
    n < 0 -> "?"
    n < 1_000 -> n.toString()
    n < 1_000_000 -> "${(n / 1000.0).roundToInt()}k"
    else -> {
        val millions = n / 1_000_000.0
        // Whole millions print without a trailing ".0" (JS's own number-to-
        // string coercion does this for free; Kotlin's Double interpolation
        // doesn't, so it's spelled out here) — one decimal place otherwise.
        val rounded = if (millions >= 10) millions.roundToInt().toDouble() else (millions * 10).roundToInt() / 10.0
        val label = if (rounded == rounded.toLong().toDouble()) rounded.toLong().toString() else rounded.toString()
        "${label}M"
    }
}

/** One usage limit the agent reports: its label ("5h"), how much of it is
 *  used, and when it resets. */
internal data class UsageWindowData(val label: String, val percent: Int, val resetCountdown: String?)

/** Every usage limit the agent reports, in its order. */
internal fun usageWindows(usage: UniffiUsageData?, nowMs: Long): List<UsageWindowData> {
    if (usage?.available != true) return emptyList()
    return usage.windows.mapNotNull { window ->
        val utilization = window.utilization?.takeIf { it.isFinite() } ?: return@mapNotNull null
        UsageWindowData(window.label, utilization.coerceIn(0.0, 100.0).roundToInt(), formatReset(window.resetsAt, nowMs))
    }
}

/** Coarse reset countdown — carried in the badge row's accessibility
 *  description: the reference keeps it on each badge's tooltip, which has no
 *  touch-device surface, so visually the phone shows the percentage only,
 *  same as mobile on touch. */
private fun formatReset(resetsAt: String?, nowMs: Long): String? {
    val target = resetsAt?.let(::parseWireTimestamp) ?: return null
    val diffMs = target - nowMs
    if (diffMs <= 0) return "resetting…"
    val totalMin = diffMs / 60_000
    val days = totalMin / 1440
    val hours = (totalMin % 1440) / 60
    val mins = totalMin % 60
    return when {
        days > 0 -> "resets in ${days}d ${hours}h"
        hours > 0 -> "resets in ${hours}h ${mins}m"
        else -> "resets in ${mins}m"
    }
}

/** `Date.parse`'s ISO tolerance, tiered: `Z`-suffixed instants, then explicit
 *  offsets, then a bare local timestamp read as UTC. */
private fun parseWireTimestamp(value: String): Long? = try {
    Instant.parse(value).toEpochMilli()
} catch (_: DateTimeParseException) {
    try {
        OffsetDateTime.parse(value).toInstant().toEpochMilli()
    } catch (_: DateTimeParseException) {
        try {
            LocalDateTime.parse(value).toInstant(ZoneOffset.UTC).toEpochMilli()
        } catch (_: DateTimeParseException) {
            null
        }
    }
}
