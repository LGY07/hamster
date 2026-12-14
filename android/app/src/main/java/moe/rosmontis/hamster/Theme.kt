package moe.rosmontis.hamster

import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext

@Composable
fun HamsterTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val colors = when {
        Build.VERSION.SDK_INT >= 31 && dark -> dynamicDarkColorScheme(LocalContext.current)
        Build.VERSION.SDK_INT >= 31 -> dynamicLightColorScheme(LocalContext.current)
        dark -> darkColorScheme(primary = Color(0xFFB8CE92), secondary = Color(0xFFC2CCAF),
            background = Color(0xFF11140D), surface = Color(0xFF11140D))
        else -> lightColorScheme(primary = Color(0xFF53643B), secondary = Color(0xFF596248),
            background = Color(0xFFF8FAF0), surface = Color(0xFFF8FAF0))
    }
    MaterialTheme(colorScheme = colors, typography = Typography(), content = content)
}
