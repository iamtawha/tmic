package com.airmic.app

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothSocket
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

class MicForegroundService : Service() {

    companion object {
        const val ACTION_START = "com.airmic.app.START"
        const val ACTION_STOP = "com.airmic.app.STOP"
        const val ACTION_SET_MUTE = "com.airmic.app.SET_MUTE"
        const val EXTRA_DEVICE_ADDRESS = "device_address"
        const val EXTRA_MUTED = "muted"

        private const val CHANNEL_ID = "airmic_stream_channel"
        private const val NOTIF_ID = 1001

        val isStreaming = AtomicBoolean(false)
        val isMuted = AtomicBoolean(false)
    }

    private var bridge: NativeAudioBridge? = null
    private var btSocket: BluetoothSocket? = null
    private var outStream: OutputStream? = null
    private val seqCounter = AtomicInteger(0)
    private var workerThread: Thread? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopStreaming()
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_SET_MUTE -> {
                val muted = intent.getBooleanExtra(EXTRA_MUTED, !isMuted.get())
                isMuted.set(muted)
                bridge?.nativeSetMuted(muted)
                return START_STICKY
            }
            ACTION_START -> {
                val address = intent.getStringExtra(EXTRA_DEVICE_ADDRESS) ?: return START_NOT_STICKY
                startForegroundWithNotification()
                startStreaming(address)
            }
        }
        return START_STICKY
    }

    private fun startForegroundWithNotification() {
        val nm = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "AirMic Streaming",
                NotificationManager.IMPORTANCE_LOW,
            )
            nm.createNotificationChannel(channel)
        }

        val notif: Notification = NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("AirMic Active")
            .setContentText("Streaming 48 kHz Opus over Bluetooth RFCOMM")
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setOngoing(true)
            .build()

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIF_ID,
                notif,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE,
            )
        } else {
            startForeground(NOTIF_ID, notif)
        }
    }

    @SuppressLint("MissingPermission")
    private fun startStreaming(deviceAddress: String) {
        stopStreaming()
        isStreaming.set(true)

        workerThread = Thread {
            try {
                val btMgr = getSystemService(BluetoothManager::class.java)
                val device = btMgr?.adapter?.getRemoteDevice(deviceAddress)
                    ?: throw IllegalStateException("Bluetooth adapter/device unavailable")

                val socket = device.createRfcommSocketToServiceRecord(AudioProtocol.RFCOMM_UUID)
                socket.connect()
                btSocket = socket
                outStream = socket.outputStream

                val nativeBridge = NativeAudioBridge { opusFrame ->
                    val stream = outStream ?: return@NativeAudioBridge
                    val seq = seqCounter.getAndIncrement() and 0xFFFF
                    val packet = AudioProtocol.framePacket(seq, opusFrame)
                    try {
                        stream.write(packet)
                    } catch (_: Exception) {
                        stopStreaming()
                        stopSelf()
                    }
                }
                bridge = nativeBridge
                if (!nativeBridge.nativeStart()) {
                    throw IllegalStateException("Failed to start Oboe + libopus engine")
                }
                nativeBridge.nativeSetMuted(isMuted.get())
            } catch (_: Exception) {
                stopStreaming()
                stopSelf()
            }
        }.apply {
            name = "AirMic-BT-Connect"
            start()
        }
    }

    private fun stopStreaming() {
        isStreaming.set(false)
        bridge?.nativeStop()
        bridge = null
        try {
            outStream?.close()
        } catch (_: Exception) {}
        outStream = null
        try {
            btSocket?.close()
        } catch (_: Exception) {}
        btSocket = null
        workerThread?.interrupt()
        workerThread = null
    }

    override fun onDestroy() {
        stopStreaming()
        super.onDestroy()
    }
}
