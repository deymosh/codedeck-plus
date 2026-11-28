package com.codedeck.plus.ui.session

import androidx.compose.foundation.background
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.cash.paparazzi.DeviceConfig
import app.cash.paparazzi.Paparazzi
import com.android.resources.Density
import com.android.ide.common.rendering.api.SessionParams
import com.codedeck.plus.ui.theme.CodeDeckTheme
import com.codedeck.plus.ui.theme.Tokens
import org.junit.Rule
import org.junit.Test
import uniffi.client_ffi.UniffiOptionChoice
import com.codedeck.plus.ui.session.SessionModeChip

/**
 * The session screen's chrome on a narrow (360dp) phone, where it has to
 * fit: the top bar with a long title, the failed-send line, and the
 * composer with its fullest row of controls while a turn runs (its button
 * is Stop).
 */
class SessionChromeSnapshotTest {

    @get:Rule
    val paparazzi = Paparazzi(
        // 1080 px at 3x density = a 360dp-wide phone.
        deviceConfig = DeviceConfig.PIXEL_6.copy(softButtons = false, screenWidth = 1080, density = Density.XXHIGH),
        renderingMode = SessionParams.RenderingMode.SHRINK,
        showSystemUi = false,
    )

    @Test
    fun session_chrome_on_a_narrow_phone() {
        paparazzi.snapshot {
            CodeDeckTheme {
                Surface(color = Tokens.Bg, contentColor = Tokens.Text) {
                    Column(Modifier.background(Tokens.Bg).fillMaxWidth()) {
                        val options = SessionOptions(
                            modelName = "deepseek-v4.1-flash", model = "gw/deepseek-v4.1-flash", models = emptyList(),
                            modes = listOf(UniffiOptionChoice("default", "Ask first", null), UniffiOptionChoice("acceptEdits", "Accept edits", null)),
                            mode = "acceptEdits", modePending = false,
                            efforts = listOf(UniffiOptionChoice("low", "Low", null), UniffiOptionChoice("high", "High", null)),
                            effort = "high",
                        )
                        SessionTopBar(
                            title = "Refactor the relay reconnect logic so a flapping socket never duplicates subscriptions",
                            workspace = "/home/dev/projects/codedeck-docker",
                            sessionState = "running",
                            onBack = {},
                            trailing = { ContextRing(82.0, alert = Tokens.Warn) {} },
                        )
                        Spacer(Modifier.height(120.dp))
                        SendFailedBar(
                            text = "Also make sure the reconnect backoff resets after a clean close",
                            failedCount = 2,
                            onRetry = {},
                        )
                        Composer(
                            draft = TextFieldState(""), placeholder = "Message…", canAttach = true, uploading = false,
                            canSend = false, onStop = {}, onAttachPhoto = {}, onAttachFile = {}, onDictate = {}, onSend = {},
                            options = { SessionOptionsChip(options) {} },
                            mode = { SessionModeChip(options, color = null) {} },
                        )
                    }
                }
            }
        }
    }
}
