package org.osminiai.mini

import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertTrue
import org.junit.Test

class HeaderContrastTest {
    @Test
    fun titleHasHighContrastOnMainAndChatHeaders() {
        val title = MiniColors.Text.luminance()
        for (background in listOf(MiniColors.Background, MiniColors.Surface)) {
            val contrast = (title + 0.05) / (background.luminance() + 0.05)
            assertTrue("Header contrast was $contrast on $background", contrast >= 7.0)
        }
    }
}
