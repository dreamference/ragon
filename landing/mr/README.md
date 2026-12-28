<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# तुमच्या स्वतःच्या हार्डवेअरवर Anthropic आणि OpenAI च्या बरोबरीचे AI.

Ragon हा एक कोडिंग एजंट आणि चॅट असिस्टंट आहे, जो टर्मिनलमध्ये किंवा स्वतःची विंडो असलेल्या अ‍ॅपमध्ये चालतो. तो तुमचा प्रोजेक्ट वाचतो, संपादित करतो आणि चाचण्या चालवतो. मॉडेल तुमच्या नियंत्रणात असलेल्या संगणकावर चालते. त्या संगणकाला नोड म्हणतात. त्या नोडवरच काम करा, किंवा तुमच्या नेटवर्कमधील दुसऱ्या संगणकावरून त्याशी कनेक्ट व्हा.

ज्या विकसकांकडे DGX Spark, AMD Ryzen AI Max+ 395 असलेला पीसी किंवा Apple silicon असलेला संगणक आहे किंवा जे यांपैकी एखादे उपकरण वापरण्याचा विचार करत आहेत आणि ज्यांना स्वतःचा कोड क्लाउडवर पाठवायचा नाही, त्यांच्यासाठी Ragon आहे.

[**इंस्टॉल**](#install) | [**GitHub वर Ragon ला स्टार द्या**](https://github.com/dreamference/ragon)

## Ragon का?

- **कोणतेही क्लाउड खाते नाही.** तुम्ही तुमच्याच नोडवर साइन इन करता. प्रति टोकनचे शुल्क नाही, आणि वापराची टेलिमेट्री नाही. [गोपनीयतेची सविस्तर माहिती](https://ragon.dreamference.ai/docs/reference/privacy/).
- **वेब शोध ऐच्छिक आहे.** तुमच्याकडून किंवा एजंटकडून शोधाची विनंती आली की क्वेरी एका शोध इंजिनकडे जाते आणि त्यात तुमच्या प्रोजेक्टमधला मजकूर असू शकतो.
- **एजंटच्या कमांड्ससाठी नेटवर्क ब्लॉक करा.** Linux वर `/airgapped on` टाइप करा. macOS वर टर्मिनलमध्ये `ragon airgapped default on` चालवा, मग Ragon पुन्हा सुरू करा.
- **जोडण्या तपासा.** `strace` इंस्टॉल असलेल्या Linux नोडवर, `ragon-admin audit egress` दाखवते की एका चाचणी सत्राने कोणकोणत्या नेटवर्क गंतव्यांशी संपर्क साधला.
- **ओपन सोर्स, मोफत वजने.** Ragon AGPL v3 अंतर्गत परवानाकृत आहे. त्याचे डिफॉल्ट मॉडेल Qwen3.8-27B आहे, आणि मॉडेलची वजने मोफत डाउनलोड करता येतात.

<a name="install"></a>
## इंस्टॉल

मॉडेल चालवायचे असेल, तर खाली तुमचा नोड निवडा. नोड आधीच तयार आहे? मग क्लायंटच्या कमांड्सकडे जा. नोडच्या डिस्कवर 44 GB जागा मोकळी ठेवा. Linux किंवा macOS नोडवर मॉडेलच्या वजनांसाठी सुमारे 20 GB डेटा डाउनलोड होतो.

नोडच्या सेटअपला अ‍ॅडमिनिस्ट्रेटर अ‍ॅक्सेस लागतो. तुम्ही आधी [Linux आणि macOS इंस्टॉलर](https://github.com/dreamference/ragon/releases/latest/download/install.sh) वाचू शकता.

### नोड: DGX Spark किंवा त्याला सुसंगत 128 GB सिस्टम

DGX Spark वर DGX OS 7 किंवा समर्थित Ubuntu 24.04 वापरा. त्यासोबत Docker आणि NVIDIA Container Toolkit वापरा. Ubuntu 24.04 चालणाऱ्या आणि 128 GB मेमरी असलेल्या AMD Ryzen AI Max+ 395 पीसीवर तीच कमांड चालवण्यापूर्वी [AMD सेटअप मार्गदर्शकातील](https://ragon.dreamference.ai/docs/nodes/amd-linux/) सूचनांनुसार ग्राफिक्ससाठी मेमरी राखून ठेवा आणि कर्नल व Docker Engine तपासा.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

सर्व्हर सुरू झाल्याचा संदेश इंस्टॉलरने दाखवल्यावर तुमच्या प्रोजेक्टच्या फोल्डरमध्ये टर्मिनल उघडा आणि `ragon` चालवा:

```bash
cd your-project && ragon
```

मशीन नोड म्हणून पात्र नसेल, तर इंस्टॉलर फक्त क्लायंट इंस्टॉल करू शकतो, म्हणून त्याचा सारांश वाचा.

### नोड: M5 किंवा त्यानंतरचे Apple silicon असलेला संगणक

macOS 27.2 किंवा त्यानंतरची आवृत्ती आणि Apple Command Line Tools (`xcode-select --install`). पायऱ्यांचे पूर्वावलोकन पाहण्यासाठी `--dry-run` हा फ्लॅग `--role node` च्या नंतर जोडा.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### नोड: AMD Ryzen AI Max+ 395 असलेले Windows 11 (64 GB किंवा अधिक)

साइन न केलेले प्रीव्ह्यू: Smart App Control बंद असणे आवश्यक आहे. अ‍ॅडमिनिस्ट्रेटर म्हणून उघडलेल्या PowerShell मध्ये चालवा. नवीन Windows नोडला त्याची मॉडेल वजने एका Linux Ragon नोडकडून मिळतात ([Windows नोड मार्गदर्शक](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### क्लायंट: Linux किंवा macOS

Linux (x86-64 किंवा Arm64), किंवा macOS 12 किंवा त्यानंतरची आवृत्ती:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### क्लायंट: Windows 11

साइन न केलेले प्रीव्ह्यू: Smart App Control बंद असणे आवश्यक आहे.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

सविस्तर माहिती: [तुमच्या मशीनला काय लागते](https://ragon.dreamference.ai/docs/get-started/system-requirements/) आणि [इंस्टॉल मार्गदर्शक](https://ragon.dreamference.ai/docs/get-started/installation/).

## मोजलेला वेग

| मशीन | लेखनाचा वेग | वाचनाचा वेग (32K-टोकन प्रॉम्प्ट) | मोजमाप | पद्धत |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | सुमारे 2190 tok/s | 2026-11-21 | [पद्धत](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [पद्धत](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [पद्धत](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395 वर Windows 11, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [पद्धत](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395 वर Linux, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [पद्धत](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

लेखनाचा वेग म्हणजे दर सेकंदाला तयार होणाऱ्या टोकन्सची संख्या. मॉडेल प्रॉम्प्टवर किती वेगाने प्रक्रिया करते हे वाचनाच्या वेगावरून समजते. प्रत्येक पद्धतीच्या दुव्यावर संबंधित मशीनला चाचणीत कोणते काम दिले होते याचे वर्णन आहे.

## याचा वापर करून तुम्ही काय करू शकता

- **टर्मिनल एजंट.** तुमच्या सँडबॉक्स आणि मंजुरीच्या सेटिंग्जनुसार तो फाइल्स संपादित करतो आणि कमांड्स व चाचण्या चालवतो. मॉडेल 262,144 टोकन्सपर्यंतच्या कॉन्टेक्स्टला समर्थन देतो; एका सत्राला किती मिळते, ते तुमच्या नोडच्या कॉन्फिगरेशनवर अवलंबून असते.
- **Night Shift.** तुमच्या Linux नोडवर ते सक्षम करा, मग `/night add` वापरून एक काम रांगेत टाका. प्रत्येक स्थानिक काम तुमच्या पुनरावलोकन आणि मर्जसाठी एक ब्रँच ठेवते.
- **चॅट आणि चित्रे.** [2026-11-30 च्या चाचणीत](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) एका 128 GB DGX Spark ने एकाच वेळी दहा संभाषणे चालवली. मॉडेलला दिलेले चित्र इनपुट DGX Spark वर चालते; AMD आणि Apple silicon नोड्स मजकूर आणि कोड घेतात.
- **तुमचे स्किल्स.** Claude Code, Gemini CLI, OpenClaw आणि Hermes कडील पात्र `SKILL.md` सूचना Ragon वाचतो. `ragon skill list` उपलब्ध स्किल्स दाखवते.

## GitHub वर Ragon ला स्टार द्या

तुमचे हार्डवेअर तयार झाल्यावर Ragon पुन्हा सहज सापडावे असे वाटते का? [dreamference/ragon](https://github.com/dreamference/ragon) उघडा आणि **Star** निवडा.

[Ragon काहीही पाठवत नाही](https://ragon.dreamference.ai/mr/privacy/)

---

NVIDIA, DGX आणि DGX Spark हे NVIDIA Corporation चे ट्रेडमार्क आहेत. AMD आणि Ryzen हे Advanced Micro Devices, Inc. चे ट्रेडमार्क आहेत. Apple, Mac आणि macOS हे Apple Inc. चे ट्रेडमार्क आहेत. Windows हा Microsoft Corporation चा ट्रेडमार्क आहे. Ragon यापैकी कोणत्याही कंपनीशी संलग्न नाही आणि यापैकी कोणत्याही कंपनीने Ragon ला आपले समर्थन दिलेले नाही.
