<div dir="rtl">

<p align="center">
  <a href="README.md">English</a> | <b>فارسی</b> | <a href="README.ar.md">العربية</a>
</p>

# AirMic

**میکروفون مجازی اندروید به ویندوز با تاخیر بسیار پایین و مصرف منابع ناچیز** — جایگزین مدرن و سبک برای WO Mic.

- **کلاینت ویندوز (`desktop-rust/`):** پیاده‌سازی‌شده با Rust + بافر حلقوی بی‌قفل (`ringbuf`) + پردازشگر صوتی لحظه‌ای DSP (`Input Gain` ← فیلتر `80 Hz` ← حذف نویز هوش مصنوعی `nnnoiseless` ← گیت هوشمند `VAD` ← `AGC & Limiter` ← اکولایزر ۳ بانده) ← خروجی `VB-Cable` (`CABLE Input`). مصرف رم در System Tray حدود **۲۰ مگابایت** با پنجره UI آنی و هات‌کی سراسری (`Ctrl+Shift+M`).
- **اپلیکیشن اندروید (`android-app/`):** کاتلین + Jetpack Compose (تم تمام‌مشکی AMOLED) + موتور C++ NDK (`Oboe 48 kHz` + `libopus 96 kbps Fullband`). اجرا در سرویس پیش‌زمینه `microphone` اندروید ۱۴+ همراه با **Push-to-Talk**، هاله زنده صدا و **میوت انتخابی با دکمه‌های ولوم** (`1×`، `2× Vol+`، `2× Vol-`، `2× Any`، `Off`).
- **۳ مسیر انتقال همزمان + سوئیچ هوشمند خودکار:**
  1. **USB (`adb reverse tcp:48110 tcp:48110`)** — اولویت ۱
  2. **Wi-Fi LAN (UDP + کشف خودکار mDNS + کد QR + جبران پکت‌لاس Opus PLC)** — اولویت ۲
  3. **Bluetooth Classic RFCOMM/SPP** (مدل WO Mic: گوشی سرور، ویندوز کلاینت) — اولویت ۳

---

## نصب سریع

### ویندوز (دستور تک‌خطی PowerShell)
> پیش‌نیاز: نصب [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) روی ویندوز.

<div dir="ltr">

```powershell
irm https://raw.githubusercontent.com/iamtawha/tmic/master/install.ps1 | iex
```

</div>

### اندروید
1. آخرین فایل `app-release.apk` را از بخش [GitHub Releases](https://github.com/iamtawha/tmic/releases) دانلود و نصب کنید، یا با `adb` نصب نمایید:
<div dir="ltr">

```powershell
adb install -r app-release.apk
```

</div>

2. هر دو نسخه ویندوز و اندروید دارای دکمه **Check for Update** متصل به GitHub Releases هستند.

---

## بیلد از سورس

### ویندوز (`desktop-rust/`)
نیازمند Rust، CMake و Visual Studio C++ Build Tools:
<div dir="ltr">

```powershell
cd desktop-rust
cargo build --release
.\target\release\airmic-desktop.exe
```

</div>

### اندروید (`android-app/`)
نیازمند JDK 17، Android SDK 35، NDK 27 و CMake 3.22.1:
<div dir="ltr">

```powershell
cd android-app
gradle assembleRelease
```

</div>

---

## مستندات فنی
- [معرفی پروژه (Project Brief)](docs/PROJECT_BRIEF.md)
- [معماری سیستم (Architecture)](docs/ARCHITECTURE.md)
- [پروتکل باینری (Wire Protocol)](docs/PROTOCOL.md)

</div>
