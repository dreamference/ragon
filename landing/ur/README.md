<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

<div dir="rtl">

# آپ کے اپنے ہارڈ ویئر پر Anthropic اور OpenAI کے برابر۔

Ragon ایک کوڈنگ ایجنٹ اور چیٹ معاون ہے، جو ٹرمینل میں بھی چلتا ہے اور اپنی الگ ونڈو والی ایپ میں بھی۔ یہ آپ کا پروجیکٹ پڑھتا ہے، اس میں ترمیم کرتا ہے اور ٹیسٹ چلاتا ہے۔ ماڈل ایک ایسے کمپیوٹر پر چلتا ہے جو آپ کے قابو میں ہو، جسے نوڈ کہا جاتا ہے۔ یا تو نوڈ پر ہی کام کریں، یا اپنے نیٹ ورک کے کسی دوسرے کمپیوٹر سے اس سے جڑیں۔

یہ ان ڈویلپرز کے لیے ہے جو DGX Spark، AMD Ryzen AI Max+ 395 PC یا Apple silicon کمپیوٹر کے مالک ہیں یا انہیں چلانے کا منصوبہ رکھتے ہیں، اور جو اپنا کوڈ کسی کلاؤڈ پر نہیں بھیجنا چاہتے۔

[**انسٹال کریں**](#install) | [**GitHub پر Ragon کو اسٹار کریں**](https://github.com/dreamference/ragon)

</div>

<div dir="rtl">

## Ragon ہی کیوں

- **کوئی کلاؤڈ اکاؤنٹ نہیں۔** آپ اپنے ہی نوڈ پر سائن اِن کرتے ہیں۔ نہ کوئی فی ٹوکن فیس اور نہ استعمال کی ٹیلی میٹری۔ [رازداری کی تفصیلات](https://ragon.dreamference.ai/docs/reference/privacy/)۔
- **ویب سرچ اختیاری ہے۔** جب آپ یا ایجنٹ سرچ مانگتے ہیں تو استفسار ایک سرچ انجن کو جاتا ہے اور اس میں آپ کے پروجیکٹ کا متن شامل ہو سکتا ہے۔
- **ایجنٹ کی کمانڈز کے لیے نیٹ ورک بند کریں۔** Linux پر ‎`/airgapped on`‎ ٹائپ کریں۔ macOS پر ٹرمینل میں ‎`ragon airgapped default on`‎ چلائیں، پھر Ragon دوبارہ شروع کریں۔
- **کنکشنز جانچیں۔** جس Linux نوڈ پر ‎`strace`‎ انسٹال ہو، وہاں ‎`ragon-admin audit egress`‎ دکھاتا ہے کہ ایک ٹیسٹ سیشن نے نیٹ ورک کی کن منزلوں سے رابطہ کیا۔
- **اوپن سورس، مفت ویٹس۔** Ragon کو AGPL v3 کے تحت لائسنس دیا گیا ہے۔ اس کا ڈیفالٹ ماڈل Qwen3.8-27B ہے، اور ویٹس مفت ڈاؤن لوڈ کیے جا سکتے ہیں۔

</div>

<div dir="rtl">

<a name="install"></a>
## انسٹال کریں

ماڈل چلانے کے لیے نیچے اپنا نوڈ چنیں۔ پہلے سے کوئی نوڈ ہے؟ کلائنٹ کمانڈز پر جائیں۔ نوڈ پر 44 GB خالی ڈسک کا بندوبست رکھیں؛ Linux یا macOS نوڈ تقریباً 20 GB ماڈل ویٹس ڈاؤن لوڈ کرتا ہے۔

نوڈ سیٹ اپ کرنے کے لیے آپ کو ایڈمنسٹریٹر کے اختیارات درکار ہیں۔ آپ پہلے [Linux اور macOS انسٹالر](https://github.com/dreamference/ragon/releases/latest/download/install.sh) پڑھ سکتے ہیں۔

</div>

<div dir="rtl">

### نوڈ: DGX Spark یا ہم آہنگ 128 GB سسٹم

DGX Spark پر DGX OS 7 یا سپورٹ شدہ Ubuntu 24.04 استعمال کریں، جس میں Docker اور NVIDIA Container Toolkit شامل ہوں۔ Ubuntu 24.04 پر 128 GB والے AMD Ryzen AI Max+ 395 PC کی صورت میں، وہی کمانڈ چلانے سے پہلے گرافکس میموری ریزرو کرنے اور کرنل اور Docker Engine جانچنے کے لیے [AMD سیٹ اپ گائیڈ](https://ragon.dreamference.ai/docs/nodes/amd-linux/) پر عمل کریں۔

</div>

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

<div dir="rtl">

جب انسٹالر اطلاع دے کہ سرور شروع ہو گیا ہے تو اپنے پروجیکٹ میں ٹرمینل کھول کر ‎`ragon`‎ چلائیں:

</div>

```bash
cd your-project && ragon
```

<div dir="rtl">

اگر مشین نوڈ کی اہلیت نہ رکھتی ہو تو انسٹالر صرف کلائنٹ انسٹال کر سکتا ہے، اس لیے اس کا خلاصہ پڑھیں۔

</div>

<div dir="rtl">

### نوڈ: M5 یا اس کے بعد کا Apple silicon کمپیوٹر

macOS 27.2 یا اس سے نیا ورژن اور Apple Command Line Tools (‎`xcode-select --install`‎) درکار ہیں۔ ‎`--role node`‎ کے بعد ‎`--dry-run`‎ شامل کریں تاکہ مراحل پہلے دیکھ لیں۔

</div>

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

<div dir="rtl">

### نوڈ: AMD Ryzen AI Max+ 395 والا Windows 11 (64 GB یا زیادہ)

غیر دستخط شدہ پری ویو: Smart App Control بند ہونا چاہیے۔ ایڈمنسٹریٹر کے طور پر کھولے گئے PowerShell میں چلائیں۔ نیا Windows نوڈ اپنے ماڈل ویٹس ایک Linux Ragon نوڈ سے حاصل کرتا ہے ([Windows نوڈ گائیڈ](https://ragon.dreamference.ai/docs/nodes/windows/))۔

</div>

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

<div dir="rtl">

### کلائنٹ: Linux یا macOS

Linux (x86-64 یا Arm64)، یا macOS 12 یا بعد کا:

</div>

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

<div dir="rtl">

### کلائنٹ: Windows 11

غیر دستخط شدہ پری ویو: Smart App Control بند ہونا چاہیے۔

</div>

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

<div dir="rtl">

تفصیلات: [آپ کی مشین کو کیا درکار ہے](https://ragon.dreamference.ai/docs/get-started/system-requirements/) اور [انسٹال گائیڈ](https://ragon.dreamference.ai/docs/get-started/installation/)۔

</div>

<div dir="rtl">

## ناپی گئی رفتاریں

| مشین | لکھنے کی رفتار | پڑھنے کی رفتار (32K-ٹوکن پرامپٹ) | ناپا گیا | طریقہ |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | ‎68.2 tok/s‎ | تقریباً ‎2190 tok/s‎ | ‎2026-11-21‎ | [طریقہ](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | ‎80.6 tok/s‎ | ‎934 tok/s‎ | ‎2026-11-30‎ | [طریقہ](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | ‎45.6 tok/s‎ | ‎434 tok/s‎ | ‎2026-11-23‎ | [طریقہ](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395 پر Windows 11, 128 GB | ‎38 tok/s‎ | ‎508 tok/s‎ | ‎2026-11-30‎ | [طریقہ](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395 پر Linux, 128 GB | ‎38.1 tok/s‎ | ‎450 tok/s‎ | ‎2026-12-04‎ | [طریقہ](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

لکھنے کی رفتار فی سیکنڈ پیدا ہونے والے ٹوکنوں کی تعداد ہے۔ پڑھنے کی رفتار ناپتی ہے کہ ماڈل پرامپٹ کو کتنی جلدی پروسیس کرتا ہے۔ ہر طریقہ لنک اس مشین کے ورک لوڈ کی وضاحت کرتا ہے۔

</div>

<div dir="rtl">

## آپ اس کے ساتھ کیا کر سکتے ہیں

- **ٹرمینل ایجنٹ۔** یہ آپ کی سینڈ باکس اور منظوریوں کی ترتیبات کے تحت فائلوں میں ترمیم کرتا ہے اور کمانڈز اور ٹیسٹ چلاتا ہے۔ ماڈل 262,144 ٹوکن تک کا سیاق و سباق سپورٹ کرتا ہے؛ ایک سیشن کو کیا ملتا ہے، یہ آپ کے نوڈ کی کنفیگریشن پر منحصر ہے۔
- **Night Shift۔** اسے اپنے Linux نوڈ پر فعال کریں، پھر ‎`/night add`‎ سے ایک ٹاسک قطار میں لگائیں۔ ہر مقامی ٹاسک آپ کے جائزہ لینے اور مرج کرنے کے لیے ایک برانچ چھوڑ جاتا ہے۔
- **چیٹس اور تصاویر۔** ایک 128 GB DGX Spark نے [‎2026-11-30‎ کے ٹیسٹ](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) میں ایک ہی وقت میں دس گفتگو سنبھالیں۔ ماڈل کو دیا جانے والا تصویری ان پٹ DGX Spark پر کام کرتا ہے؛ AMD اور Apple silicon نوڈ متن اور کوڈ قبول کرتے ہیں۔
- **آپ کی اسکلز۔** Ragon، Claude Code، Gemini CLI، OpenClaw اور Hermes کی اہل ‎`SKILL.md`‎ ہدایات پڑھتا ہے۔ ‎`ragon skill list`‎ دکھاتا ہے کہ کون سی دستیاب ہیں۔

</div>

<div dir="rtl">

## GitHub پر Ragon کو اسٹار کریں

جب آپ کا ہارڈ ویئر تیار ہو جائے تو کیا آپ Ragon کو دوبارہ تلاش کرنا چاہیں گے؟ [dreamference/ragon](https://github.com/dreamference/ragon) کھولیں اور **Star** منتخب کریں۔

</div>

<div dir="rtl">

[Ragon کچھ نہیں بھیجتا](https://ragon.dreamference.ai/ur/privacy/)

</div>

---

<p dir="rtl">NVIDIA، DGX اور DGX Spark کمپنی NVIDIA Corporation کے تجارتی نشان ہیں۔ AMD اور Ryzen کمپنی Advanced Micro Devices, Inc. کے تجارتی نشان ہیں۔ Apple، Mac اور macOS کمپنی Apple Inc. کے تجارتی نشان ہیں۔ Windows کمپنی Microsoft Corporation کا تجارتی نشان ہے۔ Ragon ان میں سے کسی کمپنی سے وابستہ نہیں ہے اور نہ ہی کسی نے اس کی توثیق کی ہے۔</p>
