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
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat

class MainActivity : ComponentActivity() {

    private var pairedDevices by mutableStateOf<List<BluetoothDevice>>(emptyList())
    private var selectedDevice by mutableStateOf<BluetoothDevice?>(null)
    private var streaming by mutableStateOf(MicForegroundService.isStreaming.get())
    private var muted by mutableStateOf(MicForegroundService.isMuted.get())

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
                    surface = Color(0xFF111111),
                )
            ) {
                AirMicScreen(
                    devices = pairedDevices,
                    selected = selectedDevice,
                    streaming = streaming,
                    muted = muted,
                    onSelect = { selectedDevice = it },
                    onToggleStream = { toggleStreaming() },
                    onToggleMute = { toggleMuteWithHaptic() },
                )
            }
        }
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (streaming && (keyCode == KeyEvent.KEYCODE_VOLUME_UP || keyCode == KeyEvent.KEYCODE_VOLUME_DOWN)) {
            toggleMuteWithHaptic()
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
            val addr = selectedDevice?.address ?: return
            val intent = Intent(this, MicForegroundService::class.java).apply {
                action = MicForegroundService.ACTION_START
                putExtra(MicForegroundService.EXTRA_DEVICE_ADDRESS, addr)
            }
            ContextCompat.startForegroundService(this, intent)
            streaming = true
        }
    }

    private fun toggleMuteWithHaptic() {
        muted = !muted
        window.decorView.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
        startService(Intent(this, MicForegroundService::class.java).apply {
            action = MicForegroundService.ACTION_SET_MUTE
            putExtra(MicForegroundService.EXTRA_MUTED, muted)
        })
    }
}

@SuppressLint("MissingPermission")
@Composable
private fun AirMicScreen(
    devices: List<BluetoothDevice>,
    selected: BluetoothDevice?,
    streaming: Boolean,
    muted: Boolean,
    onSelect: (BluetoothDevice) -> Unit,
    onToggleStream: () -> Unit,
    onToggleMute: () -> Unit,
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
            Text("AirMic (Phase 1)", color = Color.White, style = MaterialTheme.typography.headlineSmall)
            Spacer(Modifier.height(12.dp))
            Text("Paired Windows PC:", color = Color.Gray)
            Spacer(Modifier.height(8.dp))
            LazyColumn(modifier = Modifier.height(200.dp)) {
                items(devices) { dev ->
                    val isSelected = dev.address == selected?.address
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(if (isSelected) Color(0xFF1F2937) else Color(0xFF0A0A0A))
                            .clickable { onSelect(dev) }
                            .padding(12.dp),
                    ) {
                        Text(
                            text = "${dev.name ?: "Unknown"} (${dev.address})",
                            color = if (isSelected) Color.White else Color.LightGray,
                        )
                    }
                }
            }
        }

        Column(
            modifier = Modifier.fillMaxWidth(),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            if (streaming) {
                Button(
                    onClick = {
                        view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                        onToggleMute()
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = if (muted) Color(0xFFB91C1C) else Color(0xFF1D4ED8)
                    ),
                    modifier = Modifier.fillMaxWidth().height(56.dp),
                ) {
                    Text(if (muted) "MUTED (Tap or Vol Key)" else "LIVE (Tap or Vol Key to Mute)")
                }
                Spacer(Modifier.height(12.dp))
            }

            Button(
                onClick = onToggleStream,
                enabled = selected != null || streaming,
                colors = ButtonDefaults.buttonColors(
                    containerColor = if (streaming) Color(0xFF374151) else Color(0xFF059669)
                ),
                modifier = Modifier.fillMaxWidth().height(56.dp),
            ) {
                Text(if (streaming) "Disconnect" else "Connect via BT RFCOMM")
            }
        }
    }
}
