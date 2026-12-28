<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

<div dir="rtl">

# بمستوى Anthropic وOpenAI على أجهزة تملكها

Ragon وكيل برمجة ومساعد محادثة، يعمل في الطرفية أو في تطبيق له نافذته الخاصة. يقرأ مشروعك ويعدّله ويشغّل الاختبارات. ويعمل النموذج على حاسوب تتحكم فيه، يُسمّى عقدة (node). اعمل على العقدة نفسها، أو اتصل بها من حاسوب آخر على شبكتك.

هو موجّه للمطورين الذين يملكون أو يخططون لتشغيل جهاز DGX Spark أو حاسوب بمعالج AMD Ryzen AI Max+ 395 أو حاسوب بشرائح Apple silicon، ولا يريدون إرسال شيفرتهم البرمجية إلى السحابة.

[**التثبيت**](#install) | [**امنح Ragon نجمة على GitHub**](https://github.com/dreamference/ragon)

## لماذا Ragon؟

- **بلا حساب سحابي.** تسجّل الدخول إلى عقدتك الخاصة. لا رسوم لكل رمز (token) ولا تتبّع للاستخدام. [تفاصيل الخصوصية](https://ragon.dreamference.ai/docs/reference/privacy/).
- **البحث في الويب اختياري.** عندما تطلب أنت أو الوكيل إجراء بحث، يُرسَل الاستعلام إلى محرك بحث، وقد يتضمن نصًا من مشروعك.
- **احجب الشبكة عن أوامر الوكيل.** على Linux، أدخل ‎`/airgapped on`‎. وعلى macOS، شغّل ‎`ragon airgapped default on`‎ في الطرفية، ثم أعد تشغيل Ragon.
- **تحقّق من الاتصالات.** على عقدة Linux مثبّت عليها ‎`strace`‎، يعرض ‎`ragon-admin audit egress`‎ وجهات الشبكة التي اتصلت بها جلسة اختبار.
- **مفتوح المصدر وبأوزان مجانية.** يُرخَّص Ragon وفق AGPL v3. ونموذجه الافتراضي هو Qwen3.8-27B، وأوزانه متاحة مجانًا للتنزيل.

</div>

<div dir="rtl">

<a name="install"></a>

## التثبيت

لتشغيل النموذج، اختر عقدتك أدناه. لديك عقدة بالفعل؟ انتقل إلى أوامر العميل. خصص 44 GB من المساحة الحرة على قرص العقدة؛ وتنزّل عقدة Linux أو macOS نحو 20 GB من أوزان النموذج.

يحتاج إعداد العقدة إلى صلاحيات المسؤول. يمكنك [قراءة مثبّت Linux وmacOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh) أولًا.

### عقدة: DGX Spark أو نظام متوافق بذاكرة 128 GB

على DGX Spark، استخدم DGX OS 7 أو Ubuntu 24.04 المدعوم، مع Docker وNVIDIA Container Toolkit. أما على حاسوب بمعالج AMD Ryzen AI Max+ 395 وذاكرة 128 GB يعمل بنظام Ubuntu 24.04، فاتبع [دليل إعداد AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) لحجز ذاكرة الرسوميات والتحقق من النواة وDocker Engine قبل تشغيل الأمر نفسه.

</div>

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

<div dir="rtl">

عندما يبلغك المثبّت أن الخادم قد بدأ، افتح الطرفية في مجلد مشروعك وشغّل ‎`ragon`‎:

</div>

```bash
cd your-project && ragon
```

<div dir="rtl">

إذا لم يستوفِ الجهاز شروط العقدة، يمكن للمثبّت تثبيت العميل وحده، لذا اقرأ الملخّص الذي يعرضه.

### عقدة: حاسوب Apple silicon بمعالج M5 أو أحدث

يلزم macOS 27.2 أو أحدث مع Apple Command Line Tools (‎`xcode-select --install`‎). أضف ‎`--dry-run`‎ بعد ‎`--role node`‎ لمعاينة الخطوات.

</div>

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

<div dir="rtl">

### عقدة: Windows 11 بمعالج AMD Ryzen AI Max+ 395 (ذاكرة 64 GB أو أكثر)

إصدار معاينة غير موقّع: يجب إيقاف Smart App Control. شغّل الأمر في PowerShell مفتوحًا بصلاحيات المسؤول. تحصل عقدة Windows الجديدة على أوزان نموذجها من عقدة Ragon تعمل بنظام Linux ([دليل عقدة Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

</div>

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

<div dir="rtl">

### عميل: Linux أو macOS

Linux (بمعمارية x86-64 أو Arm64)، أو macOS 12 أو أحدث:

</div>

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

<div dir="rtl">

### عميل: Windows 11

إصدار معاينة غير موقّع: يجب إيقاف Smart App Control.

</div>

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

<div dir="rtl">

التفاصيل: [ما يحتاجه جهازك](https://ragon.dreamference.ai/docs/get-started/system-requirements/) و[دليل التثبيت](https://ragon.dreamference.ai/docs/get-started/installation/).

## سرعات مقاسة

| الجهاز | سرعة الكتابة | سرعة القراءة (برومبت من 32K رمز) | تاريخ القياس | الطريقة |
|---|---|---|---|---|
| NVIDIA DGX Spark، 128 GB | ‎68.2 tok/s‎ | نحو ‎2190 tok/s‎ | ‎2026-11-21‎ | [الطريقة](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max، 128 GB | ‎80.6 tok/s‎ | ‎934 tok/s‎ | ‎2026-11-30‎ | [الطريقة](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro، 64 GB | ‎45.6 tok/s‎ | ‎434 tok/s‎ | ‎2026-11-23‎ | [الطريقة](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 على AMD Ryzen AI Max+ 395، 128 GB | ‎38 tok/s‎ | ‎508 tok/s‎ | ‎2026-11-30‎ | [الطريقة](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux على AMD Ryzen AI Max+ 395، 128 GB | ‎38.1 tok/s‎ | ‎450 tok/s‎ | ‎2026-12-04‎ | [الطريقة](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

تعدّ سرعة الكتابة الرموز المولَّدة في الثانية. وتقيس سرعة القراءة سرعة معالجة النموذج للبرومبت. ويصف رابط الطريقة في كل صف عبء العمل على الجهاز.

</div>

<div dir="rtl">

## ما يمكنك فعله به

- **وكيل الطرفية.** يعدّل الملفات ويشغّل الأوامر والاختبارات وفق إعدادات العزل (sandbox) والموافقة التي حددتها. يدعم النموذج ما يصل إلى 262,144 رمز من السياق؛ وما تحصل عليه الجلسة يعتمد على تهيئة عقدتك.
- **Night Shift.** فعّل هذه الميزة على عقدة Linux، ثم أضف مهمة إلى قائمة الانتظار باستخدام ‎`/night add`‎. تترك كل مهمة محلية فرعًا تراجعه وتدمجه.
- **المحادثات والصور.** خدم DGX Spark بذاكرة 128 GB عشر محادثات متزامنة في [اختبار ‎2026-11-30‎](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). يعمل إدخال الصور إلى النموذج على DGX Spark؛ أما عقد AMD وApple silicon فتقبل النص والتعليمات البرمجية.
- **مهاراتك.** يقرأ Ragon تعليمات ‎`SKILL.md`‎ المؤهلة من Claude Code وGemini CLI وOpenClaw وHermes. ويعرض ‎`ragon skill list`‎ المهارات المتاحة منها.

## امنح Ragon نجمة على GitHub

تريد العودة إلى Ragon عندما يصبح عتادك جاهزًا؟ افتح [dreamference/ragon](https://github.com/dreamference/ragon) واختر **Star**.

</div>

<div dir="rtl">

[Ragon لا يرسل شيئًا](https://ragon.dreamference.ai/ar/privacy/)

</div>

---

<p dir="rtl">تُعدّ NVIDIA وDGX وDGX Spark علامات تجارية لشركة NVIDIA Corporation. وتُعدّ AMD وRyzen علامتين تجاريتين لشركة Advanced Micro Devices, Inc. وتُعدّ Apple وMac وmacOS علامات تجارية لشركة Apple Inc. أما Windows فهي علامة تجارية لشركة Microsoft Corporation. لا يتبع Ragon أيًّا من هذه الشركات، ولا يحظى بتأييد أيٍّ منها.</p>
