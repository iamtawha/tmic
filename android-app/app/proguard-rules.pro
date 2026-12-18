-keep class com.airmic.app.NativeAudioBridge {
    *;
}
-keepclassmembers class com.airmic.app.NativeAudioBridge {
    public void onOpusFrame(byte[]);
}
