package com.codedeck.plus.ui.transcript.rows

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DurationLabelTest {
    @Test
    fun a_quick_step_or_one_with_no_time_says_nothing() {
        assertNull(durationLabel(null))
        assertNull(durationLabel(0))
        assertNull(durationLabel(999))
    }

    @Test
    fun times_read_in_the_largest_units_that_fit() {
        assertEquals("1.0s", durationLabel(1_000))
        assertEquals("26.7s", durationLabel(26_750))
        // cut, not rounded, so a minute is never "60.0s"
        assertEquals("59.9s", durationLabel(59_999))
        assertEquals("1m", durationLabel(60_000))
        assertEquals("1m 5s", durationLabel(65_400))
        assertEquals("59m 59s", durationLabel(3_599_999))
        assertEquals("1h", durationLabel(3_600_000))
        assertEquals("2h 3m", durationLabel(7_380_000))
    }
}
