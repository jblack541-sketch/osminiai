package org.osminiai.mini

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

object MiniColors {
    val Purple = Color(0xFF9B6BFF)
    val Teal = Color(0xFF2DD4BF)
    /** Deep charcoal-navy surface palette matching the OSminiAI desktop Grok Bot-style shell. */
    val Background = Color(0xFF0C0D12)
    val Surface = Color(0xFF151720)
    val SurfaceHigh = Color(0xFF1E212E)
    val Outline = Color(0xFF2D3144)
    val Text = Color(0xFFF1F2F7)
    val Muted = Color(0xFF989DB3)
    val Good = Color(0xFF34D399)
    val Working = Color(0xFF818CF8)
    val Warn = Color(0xFFFBBF24)
    val Bad = Color(0xFFF87171)
    /** Warm amber/gold used to highlight "needs you" items. */
    val Amber = Color(0xFFF59E0B)
    val AmberSurface = Color(0xFF282014)
}

private val scheme = darkColorScheme(
    primary = MiniColors.Purple,
    onPrimary = Color.White,
    primaryContainer = Color(0xFF322659),
    onPrimaryContainer = Color(0xFFE9E2FF),
    secondary = MiniColors.Teal,
    onSecondary = Color(0xFF00201C),
    secondaryContainer = Color(0xFF123F3B),
    onSecondaryContainer = Color(0xFFB7F5EA),
    background = MiniColors.Background,
    onBackground = MiniColors.Text,
    surface = MiniColors.Surface,
    onSurface = MiniColors.Text,
    surfaceVariant = MiniColors.SurfaceHigh,
    onSurfaceVariant = MiniColors.Muted,
    surfaceContainer = MiniColors.Surface,
    surfaceContainerHigh = MiniColors.SurfaceHigh,
    surfaceContainerHighest = Color(0xFF262A3A),
    outline = MiniColors.Outline,
    outlineVariant = Color(0xFF232736),
    error = MiniColors.Bad,
)

@Composable
fun MiniTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = scheme, typography = Typography(), content = content)
}

@Composable
fun MiniAvatar(size: Dp, modifier: Modifier = Modifier) {
    Box(
        modifier
            .size(size)
            .clip(CircleShape)
            .background(Color(0xFF181A24))
            .border(2.dp, Brush.sweepGradient(listOf(MiniColors.Purple, MiniColors.Teal, MiniColors.Purple)), CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        Image(
            painter = painterResource(R.drawable.mini_avatar),
            contentDescription = "Mini",
            contentScale = ContentScale.Fit,
            modifier = Modifier.padding(size * 0.08f).size(size),
        )
    }
}

fun statusDotColor(status: String): Color = when (status) {
    "needs_you" -> MiniColors.Amber
    "working" -> MiniColors.Working
    else -> MiniColors.Good
}

@Composable
fun AgentAvatar(
    name: String,
    status: String = "ready",
    size: Dp = 42.dp,
    modifier: Modifier = Modifier,
) {
    val accent = botColor(name)
    val initial = name.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "A"
    Box(modifier = modifier.size(size)) {
        Box(
            modifier = Modifier
                .size(size)
                .clip(CircleShape)
                .background(accent.copy(alpha = 0.22f))
                .border(1.dp, accent.copy(alpha = 0.55f), CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = initial,
                color = accent,
                fontWeight = FontWeight.Bold,
                fontSize = (size.value * 0.42f).sp,
            )
        }
        Box(
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .offset(x = 1.dp, y = 1.dp)
                .size((size.value * 0.28f).coerceIn(9f, 13f).dp)
                .clip(CircleShape)
                .background(MiniColors.Background)
                .padding(1.5.dp)
                .clip(CircleShape)
                .background(statusDotColor(status)),
        )
    }
}

/** Deterministic pleasant colour per bot or agent name. */
fun botColor(bot: String): Color {
    val palette = listOf(
        Color(0xFF9B6BFF), Color(0xFF2DD4BF), Color(0xFFF472B6), Color(0xFF60A5FA),
        Color(0xFFFBBF24), Color(0xFF34D399), Color(0xFFFB923C), Color(0xFFA78BFA),
    )
    return palette[(bot.hashCode() and 0x7fffffff) % palette.size]
}