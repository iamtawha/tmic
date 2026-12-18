package com.airmic.app

import java.util.UUID

/**
 * Shared wire protocol constants matching `docs/PROTOCOL.md`.
 */
object AudioProtocol {
    val RFCOMM_UUID: UUID = UUID.fromString("7A9C3E10-4B2D-4F8A-9C1E-2D3F4A5B6C7D")

    const val MAGIC_0: Byte = 0xA1.toByte()
    const val MAGIC_1: Byte = 0x4D.toByte()
    const val HEADER_LEN = 6
    const val MAX_OPUS_PAYLOAD = 1024
    const val DEFAULT_NET_PORT = 48110
    const val MDNS_SERVICE_TYPE = "_airmic._udp."

    fun framePacket(seq: Int, opusPayload: ByteArray): ByteArray {
        val len = opusPayload.size.coerceAtMost(MAX_OPUS_PAYLOAD)
        val packet = ByteArray(HEADER_LEN + len)
        packet[0] = MAGIC_0
        packet[1] = MAGIC_1
        packet[2] = ((seq ushr 8) and 0xFF).toByte()
        packet[3] = (seq and 0xFF).toByte()
        packet[4] = ((len ushr 8) and 0xFF).toByte()
        packet[5] = (len and 0xFF).toByte()
        System.arraycopy(opusPayload, 0, packet, HEADER_LEN, len)
        return packet
    }
}
