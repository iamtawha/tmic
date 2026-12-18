<div dir="rtl">

<p align="center">
  <a href="README.md">English</a> | <a href="README.fa.md">فارسی</a> | <b>العربية</b>
</p>

# AirMic

**ميكروفون افتراضي من أندرويد إلى ويندوز بزمن استجابة منخفض جداً واستهلاك ضئيل للموارد** — بديل حديث وخفيف لـ WO Mic.

- **عميل ويندوز (`desktop-rust/`):** مبني بلغة Rust + مخزن حلقي بدون أقفال (`ringbuf`) + معالجة صوتية فورية DSP (`Input Gain` ← مرشح `80 Hz` ← عزل الضوضاء بالذكاء الاصطناعي `nnnoiseless` ← بوابة `VAD` ← `AGC & Limiter` ← موازن ثلاثي النطاق) ← إخراج إلى `VB-Cable` (`CABLE Input`). يعمل في شريط النظام باستهلاك **~20 MB RAM** مع واجهة عند الطلب واختصار كتم عام (`Ctrl+Shift+M`).
- **تطبيق أندرويد (`android-app/`):** Kotlin + Jetpack Compose (واجهة AMOLED سوداء بالكامل) + محرك C++ NDK (`Oboe 48 kHz` + `libopus 96 kbps Fullband`). يعمل داخل خدمة أمامية `microphone` متوافقة مع أندرويد 14+ مع وضع **اضغط للتحدث (PTT)**، وحلقة مستوى صوت حية، و**كتم مخصص عبر أزرار الصوت** (`1×`، `2× Vol+`، `2× Vol-`، `2× Any`، `Off`).
- **3 أوضاع اتصال + التبديل الذكي التلقائي:**
  1. **USB (`adb reverse tcp:48110 tcp:48110`)** — الأولوية 1
  2. **Wi-Fi LAN (UDP + اكتشاف تلقائي mDNS + رمز QR + تعويض فقدان الحزم Opus PLC)** — الأولوية 2
  3. **Bluetooth Classic RFCOMM/SPP** (نمط WO Mic: الهاتف خادم وويندوز عميل) — الأولوية 3

---

## التثبيت السريع

### ويندوز (أمر PowerShell واحد)
> المتطلب الأساسي: تثبيت [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) على ويندوز.

<div dir="ltr">

```powershell
irm https://raw.githubusercontent.com/iamtawha/tmic/master/install.ps1 | iex
```

</div>

### أندرويد
1. قم بتنزيل أحدث ملف `app-release.apk` من [GitHub Releases](https://github.com/iamtawha/tmic/releases)، أو ثبته عبر ADB:
<div dir="ltr">

```powershell
adb install -r app-release.apk
```

</div>

2. يتضمن كل من تطبيق ويندوز وأندرويد زر **Check for Update** مدمجاً للتحقق من التحديثات عبر GitHub Releases.

---

## البناء من المصدر

### ويندوز (`desktop-rust/`)
يتطلب Rust وCMake وأدوات Visual Studio C++ Build Tools:
<div dir="ltr">

```powershell
cd desktop-rust
cargo build --release
.\target\release\airmic-desktop.exe
```

</div>

### أندرويد (`android-app/`)
يتطلب JDK 17 وAndroid SDK 35 وNDK 27 وCMake 3.22.1:
<div dir="ltr">

```powershell
cd android-app
gradle assembleRelease
```

</div>

---

## الوثائق
- [ملخص المشروع (Project Brief)](docs/PROJECT_BRIEF.md)
- [البنية المعمارية (Architecture)](docs/ARCHITECTURE.md)
- [بروتوكول الحزم (Wire Protocol)](docs/PROTOCOL.md)

</div>
