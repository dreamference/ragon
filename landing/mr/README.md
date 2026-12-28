<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# तुमच्या स्वतःच्या हार्डवेअरवर Anthropic आणि OpenAI च्या बरोबरीचे AI.

Ragon हा एक कोडिंग एजंट आणि चॅट असिस्टंट आहे, जो टर्मिनलमध्ये किंवा स्वतःची विंडो असलेल्या अ‍ॅपमध्ये चालतो. तो तुमचा प्रोजेक्ट वाचतो, संपादित करतो आणि चाचण्या चालवतो. मॉडेल एका अशा संगणकावर चालतो जो तुमच्या नियंत्रणात आहे; त्याला नोड म्हणतात. त्या नोडवरच काम करा, किंवा तुमच्या नेटवर्कमधील दुसऱ्या संगणकावरून त्याशी कनेक्ट व्हा.

[**इंस्टॉल**](#install) | [**GitHub वर Ragon ला स्टार द्या**](https://github.com/dreamference/ragon)

## Ragon का?

- **कोणतेही क्लाउड खाते नाही.** तुम्ही तुमच्याच नोडवर साइन इन करता. प्रति टोकनचे शुल्क नाही, आणि वापराची टेलिमेट्री नाही. [गोपनीयतेची सविस्तर माहिती](https://ragon.dreamference.ai/docs/reference/privacy/).
- **वेब शोध ऐच्छिक आहे.** तुम्ही किंवा एजंट शोध मागितला, तेव्हा क्वेरी एका शोध इंजिनकडे जाते आणि त्यात तुमच्या प्रोजेक्टमधला मजकूर असू शकतो.
- **एजंटच्या कमांड्ससाठी नेटवर्क ब्लॉक करा.** Linux वर `/airgapped on` टाइप करा. macOS वर टर्मिनलमध्ये `ragon airgapped default on` चालवा, मग Ragon पुन्हा सुरू करा.
- **जोडण्या तपासा.** `strace` इंस्टॉल असलेल्या Linux नोडवर, `ragon-admin audit egress` दाखवते की एका चाचणी सत्राने कोणकोणत्या नेटवर्क गंतव्यांशी संपर्क साधला.
- **ओपन सोर्स, मोफत वजने.** Ragon AGPL v3 अंतर्गत परवानाकृत आहे. त्याचे डिफॉल्ट मॉडेल Qwen3.8-27B आहे, आणि मॉडेलची वजने मोफत डाउनलोड करता येतात.

<a name="install"></a>
## इंस्टॉल

मॉडेल चालवायचे असेल, तर खाली तुमचा नोड निवडा. नोड आधीच तयार आहे? मग क्लायंटच्या कमांड्सकडे जा. नोडवर 44 GB मोकळी डिस्क गृहित ठेवा; Linux किंवा macOS नोड सुमारे 20 GB मॉडेलची वजने डाउनलोड करतो.

नोडच्या सेटअपला अ‍ॅडमिनिस्ट्रेटर अ‍ॅक्सेस लागतो. तुम्ही आधी [Linux आणि macOS इंस्टॉलर](https://github.com/dreamference/ragon/releases/latest/download/install.sh) वाचू शकता.

### नोड: DGX Spark किंवा त्याला सुसंगत 128 GB सिस्टम

DGX Spark वर DGX OS 7 किंवा समर्थित Ubuntu 24.04 वापरा, त्यासोबत Docker आणि NVIDIA Container Toolkit. Ubuntu 24.04 वर चालणाऱ्या 128 GB च्या AMD Ryzen AI Max+ 395 PC साठी, तोच कमांड चालवण्यापूर्वी ग्राफिक्स मेमरी आरक्षित करण्यासाठी आणि कर्नल व Docker Engine तपासण्यासाठी [AMD सेटअप मार्गदर्शक](https://ragon.dreamference.ai/docs/nodes/amd-linux/) फॉलो करा.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

इंस्टॉलर सर्व्हर सुरू झाले असे सांगितले, की तुमच्या प्रोजेक्टमध्ये टर्मिनल उघडा आणि `ragon` चालवा:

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

लेखनाच्या वेगात प्रति सेकंद तयार होणाऱ्या टोकन्सची संख्या मोजली जाते. वाचनाच्या वेगात मोजले जाते की मॉडेल प्रॉम्प्ट किती जलद प्रक्रिया करतो. प्रत्येक पद्धतीच्या दुव्यावर त्या मशीनचे वर्कलोड वर्णनले आहे.

## याचा वापर करून तुम्ही काय करू शकता

- **टर्मिनल एजंट.** तुमच्या सँडबॉक्स आणि मंजुरीच्या सेटिंग्जनुसार तो फाइल्स संपादित करतो आणि कमांड्स व चाचण्या चालवतो. मॉडेल 262,144 टोकन्सपर्यंतच्या कॉन्टेक्स्टला समर्थन देतो; एका सत्राला किती मिळते, ते तुमच्या नोडच्या कॉन्फिगरेशनवर अवलंबून असते.
- **Night Shift.** तुमच्या Linux नोडवर ते सक्षम करा, मग `/night add` वापरून एक काम रांगेत टाका. प्रत्येक स्थानिक काम तुमच्या पुनरावलोकन आणि मर्जसाठी एक ब्रँच ठेवते.
- **चॅट आणि चित्रे.** [2026-11-30 च्या चाचणीत](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) एका 128 GB DGX Spark ने एकाच वेळी दहा संभाषणे चालवली. मॉडेलला दिलेले चित्र इनपुट DGX Spark वर चालते; AMD आणि Apple silicon नोड्स मजकूर आणि कोड घेतात.
- **तुमचे स्किल्स.** Claude Code, Gemini CLI, OpenClaw आणि Hermes कडील पात्र `SKILL.md` सूचना Ragon वाचतो. `ragon skill list` उपलब्ध स्किल्स दाखवते.

## GitHub वर Ragon ला स्टार द्या

तुमचे हार्डवेअर तयार झाले तेव्हा Ragon पुन्हा शोधायचे आहे? [dreamference/ragon](https://github.com/dreamference/ragon) उघडा आणि **Star** निवडा.

---

NVIDIA, DGX and DGX Spark are trademarks of NVIDIA Corporation. AMD and Ryzen are trademarks of Advanced Micro Devices, Inc. Apple, Mac and macOS are trademarks of Apple Inc. Windows is a trademark of Microsoft Corporation. Ragon is not affiliated with or endorsed by any of them.
