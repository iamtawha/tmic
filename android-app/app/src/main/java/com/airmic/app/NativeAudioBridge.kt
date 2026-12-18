package com.airmic.app

import androidx.annotation.Keep

class NativeAudioBridge(
    private val onEncodedFrame: (ByteArray) -> Unit,
) {
    companion object {
        init {
            System.loadLibrary("airmic_native")
        }
    }

    external fun nativeStart(): Boolean
    external fun nativeStop()
    external fun nativeSetMuted(muted: Boolean)
    external fun nativeGetPeak(): Float

    @Keep
    @Suppress("unused") // Invoked from native C++ JNI thread
    fun onOpusFrame(frame: ByteArray) {
        onEncodedFrame(frame)
    }
}
