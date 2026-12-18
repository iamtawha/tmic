#include <jni.h>
#include <oboe/Oboe.h>
#include <opus.h>
#include <android/log.h>
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstring>
#include <memory>
#include <vector>

#define LOG_TAG "AirMicNative"
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, __VA_ARGS__)
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)

namespace {

constexpr int32_t kSampleRate = 48000;
constexpr int32_t kChannelCount = 1;
constexpr int32_t kFrameSamples = 480; // 10 ms @ 48 kHz
constexpr int32_t kMaxOpusBytes = 1024;
constexpr int32_t kOpusBitrate = 96000; // 96 kbps Fullband studio voice

class NativeAudioEngine : public oboe::AudioStreamDataCallback {
public:
    NativeAudioEngine(JavaVM* vm, jobject callbackObj, jmethodID onOpusFrameMethod)
        : vm_(vm),
          callbackObj_(callbackObj),
          onOpusFrameMethod_(onOpusFrameMethod),
          pcmAccum_(kFrameSamples, 0.0f),
          opusOut_(kMaxOpusBytes, 0) {}

    ~NativeAudioEngine() override {
        stop();
        if (encoder_) {
            opus_encoder_destroy(encoder_);
            encoder_ = nullptr;
        }
        if (callbackObj_) {
            JNIEnv* env = nullptr;
            if (vm_->GetEnv(reinterpret_cast<void**>(&env), JNI_VERSION_1_6) == JNI_OK && env) {
                env->DeleteGlobalRef(callbackObj_);
            }
            callbackObj_ = nullptr;
        }
    }

    bool start() {
        int err = OPUS_OK;
        encoder_ = opus_encoder_create(kSampleRate, kChannelCount, OPUS_APPLICATION_AUDIO, &err);
        if (err != OPUS_OK || !encoder_) {
            LOGE("opus_encoder_create failed: %d", err);
            return false;
        }
        opus_encoder_ctl(encoder_, OPUS_SET_BITRATE(kOpusBitrate));
        opus_encoder_ctl(encoder_, OPUS_SET_BANDWIDTH(OPUS_BANDWIDTH_FULLBAND));
        opus_encoder_ctl(encoder_, OPUS_SET_SIGNAL(OPUS_SIGNAL_VOICE));
        opus_encoder_ctl(encoder_, OPUS_SET_COMPLEXITY(10));

        // Prefer VoiceCommunication for hardware AEC + primary mic beamforming (prevents room/speaker echo)
        const oboe::InputPreset presets[] = {
            oboe::InputPreset::VoiceCommunication,
            oboe::InputPreset::VoiceRecognition,
            oboe::InputPreset::Generic,
        };

        oboe::Result result = oboe::Result::ErrorInternal;
        for (auto preset : presets) {
            oboe::AudioStreamBuilder builder;
            builder.setDirection(oboe::Direction::Input)
                ->setPerformanceMode(oboe::PerformanceMode::LowLatency)
                ->setSharingMode(oboe::SharingMode::Exclusive)
                ->setInputPreset(preset)
                ->setFormat(oboe::AudioFormat::Float)
                ->setChannelCount(kChannelCount)
                ->setSampleRate(kSampleRate)
                ->setFramesPerDataCallback(kFrameSamples)
                ->setDataCallback(this);

            result = builder.openStream(stream_);
            if (result == oboe::Result::OK && stream_) {
                LOGI("Opened Oboe stream with InputPreset=%d", static_cast<int>(preset));
                break;
            }
            stream_.reset();
        }

        if (result != oboe::Result::OK || !stream_) {
            LOGE("Oboe openStream failed: %s", oboe::convertToText(result));
            return false;
        }

        result = stream_->requestStart();
        if (result != oboe::Result::OK) {
            LOGE("Oboe requestStart failed: %s", oboe::convertToText(result));
            return false;
        }

        LOGI("Oboe started: %d Hz, framesPerBurst=%d",
             stream_->getSampleRate(), stream_->getFramesPerBurst());
        return true;
    }

    void stop() {
        if (stream_) {
            stream_->stop();
            stream_->close();
            stream_.reset();
        }
        peak_.store(0.0f, std::memory_order_relaxed);
    }

    void setMuted(bool muted) {
        muted_.store(muted, std::memory_order_relaxed);
        if (muted) {
            peak_.store(0.0f, std::memory_order_relaxed);
        }
    }

    float peak() const {
        return peak_.load(std::memory_order_relaxed);
    }

    oboe::DataCallbackResult onAudioReady(
        oboe::AudioStream* /*audioStream*/,
        void* audioData,
        int32_t numFrames) override {
        const auto* input = static_cast<const float*>(audioData);
        const bool isMuted = muted_.load(std::memory_order_relaxed);

        int32_t offset = 0;
        float blockPeak = 0.0f;
        while (offset < numFrames) {
            int32_t needed = kFrameSamples - accumPos_;
            int32_t available = numFrames - offset;
            int32_t toCopy = (available < needed) ? available : needed;

            if (isMuted) {
                std::memset(pcmAccum_.data() + accumPos_, 0, sizeof(float) * toCopy);
            } else {
                for (int32_t i = 0; i < toCopy; ++i) {
                    float s = input[offset + i];
                    pcmAccum_[accumPos_ + i] = s;
                    float a = std::fabs(s);
                    if (a > blockPeak) blockPeak = a;
                }
            }

            accumPos_ += toCopy;
            offset += toCopy;

            if (accumPos_ == kFrameSamples) {
                peak_.store(isMuted ? 0.0f : blockPeak, std::memory_order_relaxed);
                encodeAndEmit();
                accumPos_ = 0;
                blockPeak = 0.0f;
            }
        }
        return oboe::DataCallbackResult::Continue;
    }

private:
    void encodeAndEmit() {
        if (!encoder_) return;
        opus_int32 encodedBytes = opus_encode_float(
            encoder_,
            pcmAccum_.data(),
            kFrameSamples,
            opusOut_.data(),
            kMaxOpusBytes);
        if (encodedBytes <= 0) {
            return;
        }

        JNIEnv* env = nullptr;
        bool attached = false;
        jint getEnvRes = vm_->GetEnv(reinterpret_cast<void**>(&env), JNI_VERSION_1_6);
        if (getEnvRes == JNI_EDETACHED) {
            if (vm_->AttachCurrentThread(&env, nullptr) != JNI_OK) {
                return;
            }
            attached = true;
        } else if (getEnvRes != JNI_OK) {
            return;
        }

        jbyteArray jFrame = env->NewByteArray(encodedBytes);
        if (jFrame) {
            env->SetByteArrayRegion(
                jFrame, 0, encodedBytes,
                reinterpret_cast<const jbyte*>(opusOut_.data()));
            env->CallVoidMethod(callbackObj_, onOpusFrameMethod_, jFrame);
            env->DeleteLocalRef(jFrame);
        }

        if (attached) {
            vm_->DetachCurrentThread();
        }
    }

    JavaVM* vm_;
    jobject callbackObj_;
    jmethodID onOpusFrameMethod_;
    std::shared_ptr<oboe::AudioStream> stream_;
    OpusEncoder* encoder_ = nullptr;
    std::atomic<bool> muted_{false};
    std::atomic<float> peak_{0.0f};
    std::vector<float> pcmAccum_;
    std::vector<unsigned char> opusOut_;
    int32_t accumPos_ = 0;
};

std::unique_ptr<NativeAudioEngine> gEngine;

} // namespace

extern "C" {

JNIEXPORT jboolean JNICALL
Java_com_airmic_app_NativeAudioBridge_nativeStart(JNIEnv* env, jobject thiz) {
    if (gEngine) {
        gEngine->stop();
        gEngine.reset();
    }

    JavaVM* vm = nullptr;
    if (env->GetJavaVM(&vm) != JNI_OK || !vm) {
        return JNI_FALSE;
    }

    jclass cls = env->GetObjectClass(thiz);
    jmethodID mid = env->GetMethodID(cls, "onOpusFrame", "([B)V");
    env->DeleteLocalRef(cls);
    if (!mid) {
        return JNI_FALSE;
    }

    jobject globalCb = env->NewGlobalRef(thiz);
    auto engine = std::make_unique<NativeAudioEngine>(vm, globalCb, mid);
    if (!engine->start()) {
        return JNI_FALSE;
    }
    gEngine = std::move(engine);
    return JNI_TRUE;
}

JNIEXPORT void JNICALL
Java_com_airmic_app_NativeAudioBridge_nativeStop(JNIEnv* /*env*/, jobject /*thiz*/) {
    if (gEngine) {
        gEngine->stop();
        gEngine.reset();
    }
}

JNIEXPORT void JNICALL
Java_com_airmic_app_NativeAudioBridge_nativeSetMuted(
    JNIEnv* /*env*/, jobject /*thiz*/, jboolean muted) {
    if (gEngine) {
        gEngine->setMuted(muted == JNI_TRUE);
    }
}

JNIEXPORT jfloat JNICALL
Java_com_airmic_app_NativeAudioBridge_nativeGetPeak(JNIEnv* /*env*/, jobject /*thiz*/) {
    return gEngine ? gEngine->peak() : 0.0f;
}

} // extern "C"
