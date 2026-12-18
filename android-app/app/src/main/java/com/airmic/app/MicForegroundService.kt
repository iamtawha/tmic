package com.airmic.app

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothServerSocket
import android.bluetooth.BluetoothSocket
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.VolumeProvider
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.util.Log
import android.widget.RemoteViews
import androidx.core.app.NotificationCompat
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.Socket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

enum class TransportMode {
    BLUETOOTH,
    WIFI_UDP,
    USB_TCP,
}

class MicForegroundService : Service() {

    companion object {
        const val ACTION_START = "com.airmic.app.START"
        const val ACTION_STOP = "com.airmic.app.STOP"
        const val ACTION_SET_MUTE = "com.airmic.app.SET_MUTE"
        const val ACTION_TOGGLE_MUTE = "com.airmic.app.TOGGLE_MUTE"
        const val EXTRA_TRANSPORT_MODE = "transport_mode"
        const val EXTRA_DEVICE_ADDRESS = "device_address"
        const val EXTRA_HOST_IP = "host_ip"
        const val EXTRA_MUTED = "muted"

        private const val CHANNEL_ID = "airmic_stream_channel"
        private const val NOTIF_ID = 1001

        val isStreaming = AtomicBoolean(false)
        val isMuted = AtomicBoolean(false)
        val isActivityForeground = AtomicBoolean(false)
        val livePeakBits = AtomicInteger(0)
        val connectedPeerName = AtomicReference<String?>(null)
    }

    private var bridge: NativeAudioBridge? = null
    private var mediaSession: MediaSession? = null
    private var activeMode: TransportMode = TransportMode.BLUETOOTH
    private var lastBgVolDir = 0
    private var lastBgVolTimeMs = 0L
    private val btServerRef = AtomicReference<BluetoothServerSocket?>(null)
    private val btSocketRef = AtomicReference<BluetoothSocket?>(null)
    private val tcpSocketRef = AtomicReference<Socket?>(null)
    private val udpSocketRef = AtomicReference<DatagramSocket?>(null)
    private val outStreamRef = AtomicReference<OutputStream?>(null)
    private val udpTargetRef = AtomicReference<Pair<InetAddress, Int>?>(null)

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
                updateNotification()
                return START_STICKY
            }
            ACTION_TOGGLE_MUTE -> {
                val muted = !isMuted.get()
                isMuted.set(muted)
                bridge?.nativeSetMuted(muted)
                vibrateConfirm()
                updateNotification()
                return START_STICKY
            }
            ACTION_START -> {
                val modeName = intent.getStringExtra(EXTRA_TRANSPORT_MODE) ?: TransportMode.BLUETOOTH.name
                val mode = runCatching { TransportMode.valueOf(modeName) }.getOrDefault(TransportMode.BLUETOOTH)
                activeMode = mode
                val address = intent.getStringExtra(EXTRA_DEVICE_ADDRESS)
                val hostIp = intent.getStringExtra(EXTRA_HOST_IP)
                startForegroundWithNotification(mode)
                startStreaming(mode, address, hostIp)
            }
        }
        return START_STICKY
    }

    private fun buildNotification(mode: TransportMode): Notification {
        val muted = isMuted.get()
        val peer = connectedPeerName.get()
        val titleText = if (peer != null) "AirMic · $peer" else "AirMic · ${mode.name}"
        val statusText = if (muted) "● MUTED" else "● LIVE"
        val statusColor = if (muted) 0xFFEF4444.toInt() else 0xFF10B981.toInt()

        val muteIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, MicForegroundService::class.java).apply { action = ACTION_TOGGLE_MUTE },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val stopIntent = PendingIntent.getService(
            this,
            2,
            Intent(this, MicForegroundService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val openIntent = PendingIntent.getActivity(
            this,
            3,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val customView = RemoteViews(packageName, R.layout.notification_airmic).apply {
            setTextViewText(R.id.notif_title, titleText)
            setTextViewText(R.id.notif_status, statusText)
            setTextColor(R.id.notif_status, statusColor)
            setTextViewText(R.id.btn_notif_mute, if (muted) "Unmute" else "Mute")
            setInt(
                R.id.btn_notif_mute,
                "setBackgroundResource",
                if (muted) R.drawable.bg_pill_red else R.drawable.bg_pill_blue,
            )
            setOnClickPendingIntent(R.id.btn_notif_mute, muteIntent)
            setOnClickPendingIntent(R.id.btn_notif_disconnect, stopIntent)
        }

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setContentIntent(openIntent)
            .setCustomContentView(customView)
            .setCustomBigContentView(customView)
            .setStyle(NotificationCompat.DecoratedCustomViewStyle())
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .build()
    }

    private fun updateNotification() {
        if (!isStreaming.get()) return
        val nm = getSystemService(NotificationManager::class.java)
        nm.notify(NOTIF_ID, buildNotification(activeMode))
    }

    private fun startForegroundWithNotification(mode: TransportMode) {
        val nm = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "AirMic Streaming",
                NotificationManager.IMPORTANCE_LOW,
            )
            nm.createNotificationChannel(channel)
        }

        val notif = buildNotification(mode)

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
    private fun startStreaming(mode: TransportMode, deviceAddress: String?, hostIp: String?) {
        stopStreaming()
        isStreaming.set(true)

        val nativeBridge = NativeAudioBridge { opusFrame ->
            if (!isStreaming.get()) return@NativeAudioBridge
            bridge?.let { livePeakBits.set(java.lang.Float.floatToRawIntBits(it.nativeGetPeak())) }
            val seq = seqCounter.getAndIncrement() and 0xFFFF
            val packet = AudioProtocol.framePacket(seq, opusFrame)

            val udpTarget = udpTargetRef.get()
            val udpSock = udpSocketRef.get()
            if (udpTarget != null && udpSock != null) {
                try {
                    udpSock.send(DatagramPacket(packet, packet.size, udpTarget.first, udpTarget.second))
                } catch (_: Exception) {}
                return@NativeAudioBridge
            }

            val stream = outStreamRef.get() ?: return@NativeAudioBridge
            try {
                stream.write(packet)
            } catch (_: Exception) {
                closeTransportSockets()
            }
        }
        bridge = nativeBridge
        if (!nativeBridge.nativeStart()) {
            stopStreaming()
            stopSelf()
            return
        }
        nativeBridge.nativeSetMuted(isMuted.get())
        startBackgroundVolumeSession()

        workerThread = Thread {
            var backoffMs = 500L
            while (isStreaming.get()) {
                try {
                    when (mode) {
                        TransportMode.BLUETOOTH -> {
                            val btMgr = getSystemService(BluetoothManager::class.java)
                            val adapter = btMgr?.adapter ?: break
                            Log.i("AirMicService", "Listening BT RFCOMM UUID=${AudioProtocol.RFCOMM_UUID}")
                            val server = adapter.listenUsingRfcommWithServiceRecord(
                                "AirMic",
                                AudioProtocol.RFCOMM_UUID,
                            )
                            btServerRef.set(server)
                            val sock = server.accept()
                            val peer = sock.remoteDevice?.name ?: sock.remoteDevice?.address ?: "Windows PC"
                            Log.i("AirMicService", "Windows PC connected via BT RFCOMM: $peer")
                            runCatching { server.close() }
                            btServerRef.set(null)
                            btSocketRef.set(sock)
                            outStreamRef.set(sock.outputStream)
                            connectedPeerName.set(peer)
                            updateNotification()
                        }
                        TransportMode.USB_TCP -> {
                            val sock = Socket("127.0.0.1", AudioProtocol.DEFAULT_NET_PORT)
                            sock.tcpNoDelay = true
                            tcpSocketRef.set(sock)
                            outStreamRef.set(sock.getOutputStream())
                            connectedPeerName.set("USB · Windows PC")
                            updateNotification()
                        }
                        TransportMode.WIFI_UDP -> {
                            val resolved = if (!hostIp.isNullOrBlank()) {
                                InetAddress.getByName(hostIp.trim()) to AudioProtocol.DEFAULT_NET_PORT
                            } else {
                                discoverViaMdns()
                            } ?: throw IllegalStateException("AirMic PC not found on LAN")

                            val sock = DatagramSocket()
                            udpSocketRef.set(sock)
                            udpTargetRef.set(resolved)
                            connectedPeerName.set("Wi-Fi · ${resolved.first.hostAddress}")
                            updateNotification()
                        }
                    }

                    backoffMs = 500L
                    while (isStreaming.get() && (outStreamRef.get() != null || udpSocketRef.get() != null)) {
                        Thread.sleep(500)
                    }
                } catch (_: InterruptedException) {
                    break
                } catch (e: Exception) {
                    Log.e("AirMicService", "Transport connect/loop error (${mode.name})", e)
                    closeTransportSockets()
                    if (!isStreaming.get()) break
                    try {
                        Thread.sleep(backoffMs)
                    } catch (_: InterruptedException) {
                        break
                    }
                    backoffMs = (backoffMs * 2).coerceAtMost(2000L)
                }
            }
        }.apply {
            name = "AirMic-Transport"
            start()
        }
    }

    private fun discoverViaMdns(): Pair<InetAddress, Int>? {
        val nsd = getSystemService(NsdManager::class.java) ?: return null
        val latch = CountDownLatch(1)
        var result: Pair<InetAddress, Int>? = null

        val discoveryListener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {}
            override fun onDiscoveryStopped(serviceType: String) {}
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                latch.countDown()
            }
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {}
            override fun onServiceLost(serviceInfo: NsdServiceInfo) {}
            override fun onServiceFound(serviceInfo: NsdServiceInfo) {
                @Suppress("DEPRECATION")
                nsd.resolveService(serviceInfo, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) {}
                    override fun onServiceResolved(info: NsdServiceInfo) {
                        @Suppress("DEPRECATION")
                        val host = info.host
                        if (host != null) {
                            result = host to info.port
                            latch.countDown()
                        }
                    }
                })
            }
        }

        nsd.discoverServices(AudioProtocol.MDNS_SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, discoveryListener)
        latch.await(4, TimeUnit.SECONDS)
        runCatching { nsd.stopServiceDiscovery(discoveryListener) }
        return result
    }

    private fun startBackgroundVolumeSession() {
        stopBackgroundVolumeSession()
        val session = MediaSession(this, "AirMicVolumeSession")
        val state = PlaybackState.Builder()
            .setState(PlaybackState.STATE_PLAYING, 0L, 1.0f)
            .build()
        session.setPlaybackState(state)
        session.setPlaybackToRemote(object : VolumeProvider(VOLUME_CONTROL_RELATIVE, 100, 50) {
            override fun onAdjustVolume(direction: Int) {
                if (direction == 0 || isActivityForeground.get() || !isStreaming.get()) return
                val prefs = getSharedPreferences("airmic_prefs", Context.MODE_PRIVATE)
                if (prefs.getBoolean("ptt_enabled", false)) return
                val modeName = prefs.getString("vol_mute_mode", VolumeMuteMode.DOUBLE_ANY.name)
                val mode = runCatching { VolumeMuteMode.valueOf(modeName!!) }
                    .getOrDefault(VolumeMuteMode.DOUBLE_ANY)

                val now = System.currentTimeMillis()
                val isDouble = (direction == lastBgVolDir) && (now - lastBgVolTimeMs <= 380L)
                lastBgVolDir = direction
                lastBgVolTimeMs = now

                val triggered = when (mode) {
                    VolumeMuteMode.OFF -> false
                    VolumeMuteMode.SINGLE_ANY -> true
                    VolumeMuteMode.DOUBLE_UP -> direction > 0 && isDouble
                    VolumeMuteMode.DOUBLE_DOWN -> direction < 0 && isDouble
                    VolumeMuteMode.DOUBLE_ANY -> isDouble
                }
                if (triggered) {
                    lastBgVolTimeMs = 0L
                    val nextMuted = !isMuted.get()
                    isMuted.set(nextMuted)
                    bridge?.nativeSetMuted(nextMuted)
                    vibrateConfirm()
                }
            }
        })
        session.isActive = true
        mediaSession = session
    }

    private fun stopBackgroundVolumeSession() {
        runCatching {
            mediaSession?.isActive = false
            mediaSession?.release()
        }
        mediaSession = null
    }

    @Suppress("DEPRECATION")
    private fun vibrateConfirm() {
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val vm = getSystemService(VibratorManager::class.java)
                vm?.defaultVibrator?.vibrate(
                    VibrationEffect.createOneShot(35, VibrationEffect.DEFAULT_AMPLITUDE)
                )
            } else {
                val v = getSystemService(Vibrator::class.java)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    v?.vibrate(VibrationEffect.createOneShot(35, VibrationEffect.DEFAULT_AMPLITUDE))
                } else {
                    v?.vibrate(35)
                }
            }
        }
    }

    private fun closeTransportSockets() {
        connectedPeerName.set(null)
        outStreamRef.set(null)
        udpTargetRef.set(null)
        runCatching { btServerRef.getAndSet(null)?.close() }
        runCatching { btSocketRef.getAndSet(null)?.close() }
        runCatching { tcpSocketRef.getAndSet(null)?.close() }
        runCatching { udpSocketRef.getAndSet(null)?.close() }
    }

    private fun stopStreaming() {
        isStreaming.set(false)
        livePeakBits.set(0)
        stopBackgroundVolumeSession()
        bridge?.nativeStop()
        bridge = null
        closeTransportSockets()
        workerThread?.interrupt()
        workerThread = null
    }

    override fun onDestroy() {
        stopStreaming()
        super.onDestroy()
    }
}
