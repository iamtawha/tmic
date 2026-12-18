package com.airmic.app

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat

class MainActivity : ComponentActivity() {

    private var pairedDevices by mutableStateOf<List<BluetoothDevice>>(emptyList())
    private var selectedDevice by mutableStateOf<BluetoothDevice?>(null)
    private var transportMode by mutableStateOf(TransportMode.BLUETOOTH)
    private var hostIp by mutableStateOf("")
    private var streaming by mutableStateOf(MicForegroundService.isStreaming.get())
    private var muted by mutableStateOf(MicForegroundService.isMuted.get())
    private var pushToTalk by mutableStateOf(false)

    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) {
        loadPairedDevices()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestRequiredPermissions()
        loadPairedDevices()

        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    background = Color.Black,
                    surface = Color(0xFF0B0B0E),
                )
            ) {
                AirMicScreen(
                    devices = pairedDevices,
                    selected = selectedDevice,
                    transportMode = transportMode,
                    hostIp = hostIp,
                    streaming = streaming,
                    muted = muted,
                    pushToTalk = pushToTalk,
                    onSelect = { selectedDevice = it },
                    onSelectTransport = { transportMode = it },
                    onHostIpChange = { hostIp = it },
                    onToggleStream = { toggleStreaming() },
                    onSetMuted = { targetMuted -> setMuteWithHaptic(targetMuted) },
                    onTogglePtt = { enabled ->
                        pushToTalk = enabled
                        if (enabled) setMuteWithHaptic(true)
                    },
                )
            }
        }
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (streaming && !pushToTalk &&
            (keyCode == KeyEvent.KEYCODE_VOLUME_UP || keyCode == KeyEvent.KEYCODE_VOLUME_DOWN)
        ) {
            setMuteWithHaptic(!muted)
            return true
        }
        return super.onKeyDown(keyCode, event)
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

    @SuppressLint("MissingPermission")
    private fun loadPairedDevices() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.BLUETOOTH_CONNECT)
            != PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val btMgr = getSystemService(BluetoothManager::class.java)
        pairedDevices = btMgr?.adapter?.bondedDevices?.toList().orEmpty()
        if (selectedDevice == null) {
            selectedDevice = pairedDevices.firstOrNull()
        }
    }

    private fun toggleStreaming() {
        if (streaming) {
            startService(Intent(this, MicForegroundService::class.java).apply {
                action = MicForegroundService.ACTION_STOP
            })
            streaming = false
        } else {
            if (transportMode == TransportMode.BLUETOOTH && selectedDevice == null) return
            val intent = Intent(this, MicForegroundService::class.java).apply {
                action = MicForegroundService.ACTION_START
                putExtra(MicForegroundService.EXTRA_TRANSPORT_MODE, transportMode.name)
                putExtra(MicForegroundService.EXTRA_DEVICE_ADDRESS, selectedDevice?.address)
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
}

@SuppressLint("MissingPermission")
@Composable
private fun AirMicScreen(
    devices: List<BluetoothDevice>,
    selected: BluetoothDevice?,
    transportMode: TransportMode,
    hostIp: String,
    streaming: Boolean,
    muted: Boolean,
    pushToTalk: Boolean,
    onSelect: (BluetoothDevice) -> Unit,
    onSelectTransport: (TransportMode) -> Unit,
    onHostIpChange: (String) -> Unit,
    onToggleStream: () -> Unit,
    onSetMuted: (Boolean) -> Unit,
    onTogglePtt: (Boolean) -> Unit,
) {
    val view = LocalView.current
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .padding(20.dp),
        verticalArrangement = Arrangement.SpaceBetween,
    ) {
        Column {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "AirMic",
                    color = Color.White,
                    style = MaterialTheme.typography.headlineMedium,
                    fontWeight = FontWeight.Bold,
                )
                Text(
                    text = if (streaming) "STREAMING" else "IDLE",
                    color = if (streaming) Color(0xFF10B981) else Color(0xFF6B7280),
                    fontWeight = FontWeight.SemiBold,
                )
            }

            Spacer(Modifier.height(12.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                listOf(
                    TransportMode.BLUETOOTH to "BT",
                    TransportMode.WIFI_UDP to "Wi-Fi",
                    TransportMode.USB_TCP to "USB",
                ).forEach { (mode, label) ->
                    val active = transportMode == mode
                    Button(
                        onClick = { if (!streaming) onSelectTransport(mode) },
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (active) Color(0xFF1D4ED8) else Color(0xFF111827),
                        ),
                        modifier = Modifier.weight(1f),
                    ) {
                        Text(label, color = Color.White)
                    }
                }
            }

            Spacer(Modifier.height(10.dp))
            when (transportMode) {
                TransportMode.BLUETOOTH -> {
                    Text("Paired Windows PC", color = Color(0xFF9CA3AF))
                    Spacer(Modifier.height(6.dp))
                    LazyColumn(
                        modifier = Modifier
                            .height(130.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .background(Color(0xFF0A0A0C)),
                    ) {
                        items(devices) { dev ->
                            val isSelected = dev.address == selected?.address
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .background(if (isSelected) Color(0xFF182234) else Color.Transparent)
                                    .clickable { onSelect(dev) }
                                    .padding(12.dp),
                            ) {
                                Text(
                                    text = "${dev.name ?: "Unknown"} (${dev.address})",
                                    color = if (isSelected) Color.White else Color(0xFF9CA3AF),
                                )
                            }
                        }
                    }
                }
                TransportMode.WIFI_UDP -> {
                    OutlinedTextField(
                        value = hostIp,
                        onValueChange = onHostIpChange,
                        label = { Text("PC IP (blank = Auto mDNS)") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                TransportMode.USB_TCP -> {
                    Text(
                        "USB Mode: run 'adb reverse tcp:48110 tcp:48110' on PC",
                        color = Color(0xFF9CA3AF),
                    )
                }
            }
        }

        // Large central Mute / Push-to-Talk button
        Column(
            modifier = Modifier.fillMaxWidth(),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            val circleColor = when {
                !streaming -> Color(0xFF111827)
                muted -> Color(0xFF7F1D1D)
                else -> Color(0xFF065F46)
            }
            val borderColor = when {
                !streaming -> Color(0xFF374151)
                muted -> Color(0xFFEF4444)
                else -> Color(0xFF10B981)
            }

            Box(
                modifier = Modifier
                    .size(168.dp)
                    .clip(CircleShape)
                    .background(circleColor)
                    .border(3.dp, borderColor, CircleShape)
                    .pointerInput(streaming, pushToTalk, muted) {
                        if (!streaming) return@pointerInput
                        if (pushToTalk) {
                            detectTapGestures(
                                onPress = {
                                    view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                                    onSetMuted(false)
                                    tryAwaitRelease()
                                    view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                                    onSetMuted(true)
                                }
                            )
                        } else {
                            detectTapGestures(
                                onTap = {
                                    view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                                    onSetMuted(!muted)
                                }
                            )
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = when {
                        !streaming -> "OFFLINE"
                        pushToTalk && muted -> "HOLD TO TALK"
                        muted -> "MUTED"
                        else -> "LIVE"
                    },
                    color = Color.White,
                    fontWeight = FontWeight.Bold,
                )
            }

            Spacer(Modifier.height(16.dp))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Push-to-Talk Mode", color = Color(0xFFD1D5DB))
                Switch(checked = pushToTalk, onCheckedChange = onTogglePtt)
            }
        }

        Button(
            onClick = onToggleStream,
            enabled = streaming || transportMode != TransportMode.BLUETOOTH || selected != null,
            colors = ButtonDefaults.buttonColors(
                containerColor = if (streaming) Color(0xFF374151) else Color(0xFF059669),
            ),
            shape = RoundedCornerShape(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .height(54.dp),
        ) {
            Text(
                text = if (streaming) "Disconnect" else "Connect (${transportMode.name})",
                color = Color.White,
                fontWeight = FontWeight.SemiBold,
            )
        }
    }
}
