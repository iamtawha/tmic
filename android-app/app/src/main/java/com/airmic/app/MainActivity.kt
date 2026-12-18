package com.airmic.app

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import kotlinx.coroutines.delay
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import java.io.File

sealed interface AppUpdateState {
    data object Idle : AppUpdateState
    data object Checking : AppUpdateState
    data object UpToDate : AppUpdateState
    data class Available(val tag: String, val url: String) : AppUpdateState
    data class Downloading(val tag: String) : AppUpdateState
    data class Error(val msg: String) : AppUpdateState
}

enum class VolumeMuteMode(val label: String) {
    SINGLE_ANY("1× Vol +/-"),
    DOUBLE_UP("2× Vol +"),
    DOUBLE_DOWN("2× Vol -"),
    DOUBLE_ANY("2× Vol +/-"),
    OFF("Off"),
}

class MainActivity : ComponentActivity() {

    private var transportMode by mutableStateOf(TransportMode.BLUETOOTH)
    private var hostIp by mutableStateOf("")
    private var streaming by mutableStateOf(MicForegroundService.isStreaming.get())
    private var muted by mutableStateOf(MicForegroundService.isMuted.get())
    private var pushToTalk by mutableStateOf(false)
    private var volumeMuteMode by mutableStateOf(VolumeMuteMode.DOUBLE_ANY)
    private var updateState by mutableStateOf<AppUpdateState>(AppUpdateState.Idle)
    private var lastVolKeyCode = 0
    private var lastVolKeyTimeMs = 0L

    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) {}

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        requestRequiredPermissions()

        val prefs = getSharedPreferences("airmic_prefs", Context.MODE_PRIVATE)
        val savedMode = prefs.getString("vol_mute_mode", VolumeMuteMode.DOUBLE_ANY.name)
        volumeMuteMode = runCatching { VolumeMuteMode.valueOf(savedMode!!) }
            .getOrDefault(VolumeMuteMode.DOUBLE_ANY)

        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    background = Color.Black,
                    surface = Color(0xFF0D1017),
                )
            ) {
                AirMicScreen(
                    transportMode = transportMode,
                    hostIp = hostIp,
                    streaming = streaming,
                    muted = muted,
                    pushToTalk = pushToTalk,
                    volumeMuteMode = volumeMuteMode,
                    updateState = updateState,
                    onSelectTransport = { transportMode = it },
                    onHostIpChange = { hostIp = it },
                    onToggleStream = { toggleStreaming() },
                    onSetMuted = { targetMuted -> setMuteWithHaptic(targetMuted) },
                    onTogglePtt = { enabled ->
                        pushToTalk = enabled
                        prefs.edit().putBoolean("ptt_enabled", enabled).apply()
                        if (enabled) setMuteWithHaptic(true)
                    },
                    onSelectVolumeMode = { mode ->
                        volumeMuteMode = mode
                        prefs.edit().putString("vol_mute_mode", mode.name).apply()
                    },
                    onCheckUpdate = { checkForUpdate() },
                    onOpenUpdateUrl = { tag, url ->
                        downloadAndInstallApk(tag, url)
                    },
                )
            }
        }
    }

    override fun onResume() {
        super.onResume()
        MicForegroundService.isActivityForeground.set(true)
        muted = MicForegroundService.isMuted.get()
        streaming = MicForegroundService.isStreaming.get()
    }

    override fun onPause() {
        MicForegroundService.isActivityForeground.set(false)
        super.onPause()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        val isVolUp = keyCode == KeyEvent.KEYCODE_VOLUME_UP
        val isVolDown = keyCode == KeyEvent.KEYCODE_VOLUME_DOWN
        if (!streaming || pushToTalk || (!isVolUp && !isVolDown)) {
            return super.onKeyDown(keyCode, event)
        }

        val now = System.currentTimeMillis()
        val isDouble = (keyCode == lastVolKeyCode) && (now - lastVolKeyTimeMs <= 380L)
        lastVolKeyCode = keyCode
        lastVolKeyTimeMs = now

        val triggered = when (volumeMuteMode) {
            VolumeMuteMode.OFF -> false
            VolumeMuteMode.SINGLE_ANY -> true
            VolumeMuteMode.DOUBLE_UP -> isVolUp && isDouble
            VolumeMuteMode.DOUBLE_DOWN -> isVolDown && isDouble
            VolumeMuteMode.DOUBLE_ANY -> isDouble
        }

        if (triggered) {
            lastVolKeyTimeMs = 0L
            setMuteWithHaptic(!muted)
            return true
        }
        return if (volumeMuteMode == VolumeMuteMode.OFF) {
            super.onKeyDown(keyCode, event)
        } else {
            true // consume volume key so OS volume bar doesn't pop up during double-tap
        }
    }

    private fun requestRequiredPermissions() {
        val perms = buildList {
            add(Manifest.permission.RECORD_AUDIO)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                add(Manifest.permission.BLUETOOTH_CONNECT)
                add(Manifest.permission.BLUETOOTH_SCAN)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                add(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
        val missing = perms.filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isNotEmpty()) {
            permissionLauncher.launch(missing.toTypedArray())
        }
    }

    private fun toggleStreaming() {
        if (streaming) {
            startService(Intent(this, MicForegroundService::class.java).apply {
                action = MicForegroundService.ACTION_STOP
            })
            streaming = false
        } else {
            val intent = Intent(this, MicForegroundService::class.java).apply {
                action = MicForegroundService.ACTION_START
                putExtra(MicForegroundService.EXTRA_TRANSPORT_MODE, transportMode.name)
                putExtra(MicForegroundService.EXTRA_HOST_IP, hostIp)
            }
            ContextCompat.startForegroundService(this, intent)
            streaming = true
            if (pushToTalk) {
                setMuteWithHaptic(true)
            }
        }
    }

    private fun setMuteWithHaptic(targetMuted: Boolean) {
        muted = targetMuted
        window.decorView.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
        if (streaming) {
            startService(Intent(this, MicForegroundService::class.java).apply {
                action = MicForegroundService.ACTION_SET_MUTE
                putExtra(MicForegroundService.EXTRA_MUTED, targetMuted)
            })
        }
    }

    private fun checkForUpdate() {
        if (updateState is AppUpdateState.Checking) return
        updateState = AppUpdateState.Checking
        val currentVer = runCatching {
            packageManager.getPackageInfo(packageName, 0).versionName ?: "0.1.0"
        }.getOrDefault("0.1.0")

        Thread {
            val nextState = try {
                val conn = (URL("https://api.github.com/repos/iamtawha/tmic/releases/latest")
                    .openConnection() as HttpURLConnection).apply {
                    connectTimeout = 7000
                    readTimeout = 7000
                    setRequestProperty("User-Agent", "AirMic-Android")
                    setRequestProperty("Accept", "application/vnd.github+json")
                }
                val code = conn.responseCode
                if (code == 404) {
                    AppUpdateState.UpToDate
                } else if (code in 200..299) {
                    val body = conn.inputStream.bufferedReader().readText()
                    val json = JSONObject(body)
                    val tag = json.optString("tag_name", "")
                    val clean = tag.removePrefix("v")
                    if (clean.isEmpty() || clean == currentVer) {
                        AppUpdateState.UpToDate
                    } else {
                        var apkUrl = json.optString("html_url", "https://github.com/iamtawha/tmic/releases")
                        val assets = json.optJSONArray("assets")
                        if (assets != null) {
                            for (i in 0 until assets.length()) {
                                val a = assets.getJSONObject(i)
                                val name = a.optString("name", "")
                                if (name.endsWith(".apk", ignoreCase = true)) {
                                    apkUrl = a.optString("browser_download_url", apkUrl)
                                    break
                                }
                            }
                        }
                        AppUpdateState.Available(tag, apkUrl)
                    }
                } else {
                    AppUpdateState.Error("HTTP $code")
                }
            } catch (_: Exception) {
                AppUpdateState.Error("Network error")
            }
            runOnUiThread { updateState = nextState }
        }.start()
    }

    private fun downloadAndInstallApk(tag: String, url: String) {
        if (updateState is AppUpdateState.Downloading) return
        updateState = AppUpdateState.Downloading(tag)
        Thread {
            try {
                val apkFile = File(cacheDir, "airmic-update.apk")
                val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                    instanceFollowRedirects = true
                    connectTimeout = 15000
                    readTimeout = 30000
                    setRequestProperty("User-Agent", "AirMic-Android")
                }
                conn.inputStream.use { input ->
                    apkFile.outputStream().use { output -> input.copyTo(output) }
                }
                val apkUri: Uri = FileProvider.getUriForFile(
                    this,
                    "${packageName}.fileprovider",
                    apkFile,
                )
                val installIntent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(apkUri, "application/vnd.android.package-archive")
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                runOnUiThread {
                    updateState = AppUpdateState.Idle
                    startActivity(installIntent)
                }
            } catch (_: Exception) {
                runOnUiThread { updateState = AppUpdateState.Error("Download failed") }
            }
        }.start()
    }
}

@Composable
private fun AirMicScreen(
    transportMode: TransportMode,
    hostIp: String,
    streaming: Boolean,
    muted: Boolean,
    pushToTalk: Boolean,
    volumeMuteMode: VolumeMuteMode,
    updateState: AppUpdateState,
    onSelectTransport: (TransportMode) -> Unit,
    onHostIpChange: (String) -> Unit,
    onToggleStream: () -> Unit,
    onSetMuted: (Boolean) -> Unit,
    onTogglePtt: (Boolean) -> Unit,
    onSelectVolumeMode: (VolumeMuteMode) -> Unit,
    onCheckUpdate: () -> Unit,
    onOpenUpdateUrl: (String, String) -> Unit,
) {
    val view = LocalView.current
    val currentMuted by rememberUpdatedState(muted)
    val currentOnSetMuted by rememberUpdatedState(onSetMuted)
    var livePeak by remember { mutableFloatStateOf(0f) }
    var connectedPeer by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(streaming, muted) {
        while (streaming) {
            connectedPeer = MicForegroundService.connectedPeerName.get()
            livePeak = if (!muted) {
                java.lang.Float.intBitsToFloat(MicForegroundService.livePeakBits.get())
                    .coerceIn(0f, 1f)
            } else {
                0f
            }
            delay(80)
        }
        livePeak = 0f
        connectedPeer = null
    }

    val cardBg = Color(0xFF0D1017)
    val cardBorder = Color(0xFF1E2433)
    val emerald = Color(0xFF10B981)
    val crimson = Color(0xFFEF4444)

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 20.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.SpaceBetween,
    ) {
        // Top Header + Transport Card
        Column {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column {
                    Text(
                        "AirMic",
                        color = Color.White,
                        fontSize = 26.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        "48 kHz Opus · Low Latency",
                        color = Color(0xFF64748B),
                        fontSize = 12.sp,
                    )
                    Spacer(Modifier.height(4.dp))
                    val (updText, updColor) = when (updateState) {
                        AppUpdateState.Idle -> "Check for Update" to Color(0xFF60A5FA)
                        AppUpdateState.Checking -> "Checking..." to Color(0xFFF59E0B)
                        AppUpdateState.UpToDate -> "Up to date ✓" to emerald
                        is AppUpdateState.Available -> "Update ${updateState.tag} ⬇" to emerald
                        is AppUpdateState.Downloading -> "Downloading ${updateState.tag}..." to Color(0xFFF59E0B)
                        is AppUpdateState.Error -> "${updateState.msg} · Retry" to crimson
                    }
                    Text(
                        text = updText,
                        color = updColor,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.clickable {
                            if (updateState is AppUpdateState.Available) {
                                onOpenUpdateUrl(updateState.tag, updateState.url)
                            } else {
                                onCheckUpdate()
                            }
                        },
                    )
                }

                val (pillText, pillColor) = when {
                    !streaming -> "● STANDBY" to Color(0xFF64748B)
                    connectedPeer != null -> "● $connectedPeer" to emerald
                    else -> "● WAITING (${transportMode.name})" to Color(0xFFF59E0B)
                }
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(20.dp))
                        .background(pillColor.copy(alpha = 0.14f))
                        .border(1.dp, pillColor.copy(alpha = 0.45f), RoundedCornerShape(20.dp))
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text(
                        text = pillText,
                        color = pillColor,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }

            Spacer(Modifier.height(18.dp))

            // Segmented Transport Picker
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cardBg)
                    .border(1.dp, cardBorder, RoundedCornerShape(14.dp))
                    .padding(4.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                listOf(
                    TransportMode.BLUETOOTH to "Bluetooth",
                    TransportMode.WIFI_UDP to "Wi-Fi",
                    TransportMode.USB_TCP to "USB",
                ).forEach { (mode, label) ->
                    val active = transportMode == mode
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(10.dp))
                            .background(if (active) Color(0xFF1D4ED8) else Color.Transparent)
                            .clickable(enabled = !streaming) { onSelectTransport(mode) }
                            .padding(vertical = 10.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = label,
                            color = if (active) Color.White else Color(0xFF94A3B8),
                            fontSize = 13.sp,
                            fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
            }

            Spacer(Modifier.height(12.dp))

            // Contextual Transport Info Card
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cardBg)
                    .border(1.dp, cardBorder, RoundedCornerShape(14.dp))
                    .padding(14.dp),
            ) {
                when (transportMode) {
                    TransportMode.BLUETOOTH -> {
                        Text(
                            "Tap Start Stream below, then select this phone in AirMic on Windows.",
                            color = Color(0xFF94A3B8),
                            fontSize = 13.sp,
                            lineHeight = 19.sp,
                        )
                    }
                    TransportMode.WIFI_UDP -> {
                        OutlinedTextField(
                            value = hostIp,
                            onValueChange = onHostIpChange,
                            enabled = !streaming,
                            label = { Text("PC IP (leave blank for Auto mDNS)") },
                            singleLine = true,
                            colors = OutlinedTextFieldDefaults.colors(
                                focusedBorderColor = Color(0xFF3B82F6),
                                unfocusedBorderColor = cardBorder,
                                focusedTextColor = Color.White,
                                unfocusedTextColor = Color.White,
                            ),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                    TransportMode.USB_TCP -> {
                        Text(
                            "USB ADB Mode: run 'adb reverse tcp:48110 tcp:48110' on PC.",
                            color = Color(0xFF94A3B8),
                            fontSize = 13.sp,
                            lineHeight = 19.sp,
                        )
                    }
                }
            }
        }

        // Centerpiece Mute / Push-to-Talk Pad
        Column(
            modifier = Modifier.fillMaxWidth(),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            val circleColor = when {
                !streaming -> Color(0xFF0D1017)
                muted -> Color(0xFF450A0A)
                else -> Color(0xFF064E3B)
            }
            val ringColor = when {
                !streaming -> Color(0xFF1E293B)
                muted -> crimson
                else -> emerald
            }

            Box(
                modifier = Modifier
                    .size(184.dp)
                    .clip(CircleShape)
                    .background(ringColor.copy(alpha = (0.10f + livePeak * 0.35f).coerceAtMost(0.45f)))
                    .padding((12f - livePeak * 6f).coerceIn(5f, 12f).dp)
                    .clip(CircleShape)
                    .background(circleColor)
                    .border(2.5.dp, ringColor, CircleShape)
                    .pointerInput(streaming, pushToTalk) {
                        if (!streaming) return@pointerInput
                        if (pushToTalk) {
                            detectTapGestures(
                                onPress = {
                                    view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                                    currentOnSetMuted(false)
                                    tryAwaitRelease()
                                    view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                                    currentOnSetMuted(true)
                                }
                            )
                        } else {
                            detectTapGestures(
                                onTap = {
                                    view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                                    currentOnSetMuted(!currentMuted)
                                }
                            )
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(
                        text = when {
                            !streaming -> "OFFLINE"
                            pushToTalk && muted -> "HOLD"
                            muted -> "MUTED"
                            else -> "LIVE"
                        },
                        color = Color.White,
                        fontSize = 22.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Spacer(Modifier.height(4.dp))
                    Text(
                        text = when {
                            !streaming -> "Ready"
                            pushToTalk -> "Push-to-Talk"
                            else -> "Tap or Vol +/-"
                        },
                        color = ringColor,
                        fontSize = 12.sp,
                        textAlign = TextAlign.Center,
                    )
                }
            }

            Spacer(Modifier.height(18.dp))

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cardBg)
                    .border(1.dp, cardBorder, RoundedCornerShape(14.dp))
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column {
                    Text("Push-to-Talk", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                    Text("Hold pad to unmute", color = Color(0xFF64748B), fontSize = 11.sp)
                }
                Switch(
                    checked = pushToTalk,
                    onCheckedChange = onTogglePtt,
                    colors = SwitchDefaults.colors(checkedTrackColor = emerald),
                )
            }

            Spacer(Modifier.height(10.dp))

            // Hardware Volume Key Mute Selector
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cardBg)
                    .border(1.dp, cardBorder, RoundedCornerShape(14.dp))
                    .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                Text("Volume Key Mute", color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                Spacer(Modifier.height(8.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    VolumeMuteMode.entries.forEach { mode ->
                        val active = volumeMuteMode == mode
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .clip(RoundedCornerShape(8.dp))
                                .background(if (active) Color(0xFF1D4ED8) else Color(0xFF161B26))
                                .clickable { onSelectVolumeMode(mode) }
                                .padding(vertical = 7.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = mode.label,
                                color = if (active) Color.White else Color(0xFF94A3B8),
                                fontSize = 10.sp,
                                fontWeight = if (active) FontWeight.Bold else FontWeight.Normal,
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        }

        // Bottom Primary Action Button
        Button(
            onClick = onToggleStream,
            colors = ButtonDefaults.buttonColors(
                containerColor = if (streaming) Color(0xFF1E293B) else emerald,
            ),
            shape = RoundedCornerShape(14.dp),
            modifier = Modifier
                .fillMaxWidth()
                .height(54.dp),
        ) {
            Text(
                text = if (streaming) "Stop Stream" else "Start Stream",
                color = if (streaming) Color.White else Color.Black,
                fontSize = 15.sp,
                fontWeight = FontWeight.Bold,
            )
        }
    }
}
