<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# अपने हार्डवेयर पर Anthropic और OpenAI की बराबरी। Claude और Codex के साथ पूरी तरह संगत।

Ragon एक कोडिंग एजेंट और चैट असिस्टेंट है — टर्मिनल में भी चलता है और अपनी अलग विंडो वाले ऐप में भी। यह आपका प्रोजेक्ट पढ़ता है, उसमें बदलाव करता है और टेस्ट चलाता है। मॉडल ऐसे कंप्यूटर पर चलता है जिस पर आपका नियंत्रण होता है। इसे नोड (node) कहा जाता है। या तो नोड पर ही काम करें, या अपने नेटवर्क के किसी दूसरे कंप्यूटर से उससे जुड़ें।

यह उन डेवलपर्स के लिए है जो DGX Spark, AMD Ryzen AI Max+ 395 PC या Apple silicon कंप्यूटर के मालिक हैं या इनमें से किसी का इस्तेमाल करने की योजना बना रहे हैं और अपना कोड क्लाउड पर नहीं भेजना चाहते।

[**इंस्टॉल करें**](#install) | [**GitHub पर Ragon को स्टार करें**](https://github.com/dreamference/ragon)

## Ragon क्यों?

- **किसी क्लाउड अकाउंट की ज़रूरत नहीं।** आप अपने ही नोड पर साइन इन करते हैं। टोकन के हिसाब से कोई शुल्क नहीं, और इस्तेमाल की कोई टेलीमेट्री नहीं। [प्राइवेसी की जानकारी](https://ragon.dreamference.ai/docs/reference/privacy/)।
- **वेब सर्च वैकल्पिक है।** चाहे सर्च का अनुरोध आप करें या एजेंट, क्वेरी एक सर्च इंजन को जाती है और उसमें आपके प्रोजेक्ट का टेक्स्ट शामिल हो सकता है।
- **एजेंट की कमांड के लिए नेटवर्क ब्लॉक करें।** Linux पर `/airgapped on` टाइप करें। macOS पर टर्मिनल में `ragon airgapped default on` चलाएँ, फिर Ragon को रीस्टार्ट करें।
- **कनेक्शन जाँचें।** Linux नोड पर, जहाँ `strace` इंस्टॉल हो, `ragon-admin audit egress` दिखाता है कि एक टेस्ट सेशन ने नेटवर्क के किन डेस्टिनेशन से संपर्क किया।
- **ओपन सोर्स, मुफ़्त वेट्स।** Ragon AGPL v3 के तहत लाइसेंस्ड है। इसका डिफ़ॉल्ट मॉडल Qwen3.8-27B है, और इसके वेट्स मुफ़्त डाउनलोड किए जा सकते हैं।

<a name="install"></a>
## इंस्टॉल करें

मॉडल चलाने के लिए नीचे से अपना नोड चुनें। पहले से नोड है? क्लाइंट के कमांड पर चले जाएँ। नोड के लिए 44 GB खाली डिस्क का इंतज़ाम रखें; Linux या macOS नोड लगभग 20 GB मॉडल वेट्स डाउनलोड करता है।

नोड सेटअप के लिए एडमिनिस्ट्रेटर एक्सेस चाहिए। आप पहले [Linux और macOS इंस्टॉलर](https://github.com/dreamference/ragon/releases/latest/download/install.sh) पढ़ सकते हैं।

### नोड: DGX Spark या कोई संगत 128 GB सिस्टम

DGX Spark पर DGX OS 7 या समर्थित Ubuntu 24.04 का इस्तेमाल करें, साथ में Docker और NVIDIA Container Toolkit। Ubuntu 24.04 वाले 128 GB AMD Ryzen AI Max+ 395 PC पर, वही कमांड चलाने से पहले ग्राफ़िक्स मेमोरी रिज़र्व करने और कर्नल तथा Docker Engine जाँचने के लिए [AMD सेटअप गाइड](https://ragon.dreamference.ai/docs/nodes/amd-linux/) फ़ॉलो करें।

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

जब इंस्टॉलर बताए कि सर्वर शुरू हो गया है, तो अपने प्रोजेक्ट में टर्मिनल खोलकर `ragon` चलाएँ:

```bash
cd your-project && ragon
```

अगर मशीन नोड बनने की शर्तें पूरी न करती हो, तो इंस्टॉलर सिर्फ़ क्लाइंट इंस्टॉल कर सकता है, इसलिए उसका सारांश पढ़ें।

### नोड: M5 या बाद का Apple silicon कंप्यूटर

macOS 27.2 या बाद का वर्ज़न, और Apple Command Line Tools (`xcode-select --install`) चाहिए। स्टेप्स का प्रीव्यू देखने के लिए `--dry-run` को `--role node` के बाद जोड़ें।

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### नोड: AMD Ryzen AI Max+ 395 वाला Windows 11 (64 GB या ज़्यादा)

अनसाइन्ड प्रीव्यू: Smart App Control बंद होना चाहिए। PowerShell को एडमिनिस्ट्रेटर के रूप में खोलकर उसमें चलाएँ। नया Windows नोड अपने मॉडल वेट्स एक Linux Ragon नोड से लेता है ([Windows नोड गाइड](https://ragon.dreamference.ai/docs/nodes/windows/))।

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### क्लाइंट: Linux या macOS

Linux (x86-64 या Arm64), या macOS 12 या बाद का वर्ज़न:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### क्लाइंट: Windows 11

अनसाइन्ड प्रीव्यू: Smart App Control बंद होना चाहिए।

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

ज़्यादा जानकारी: [आपकी मशीन को क्या चाहिए](https://ragon.dreamference.ai/docs/get-started/system-requirements/) और [इंस्टॉल गाइड](https://ragon.dreamference.ai/docs/get-started/installation/)।

## मापी गई गति

| मशीन | लिखने की गति | पढ़ने की गति (32K-टोकन प्रॉम्प्ट) | मापन की तिथि | विधि |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | लगभग 2190 tok/s | 2026-11-21 | [विधि](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [विधि](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [विधि](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395 पर Windows 11, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [विधि](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395 पर Linux, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [विधि](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

लिखने की गति में प्रति सेकंड जनरेट हुए टोकन गिने जाते हैं। पढ़ने की गति नापती है कि मॉडल प्रॉम्प्ट कितनी जल्दी प्रोसेस करता है। हर विधि लिंक उस मशीन के वर्कलोड का विवरण देता है।

## इससे आप क्या कर सकते हैं

- **टर्मिनल एजेंट।** यह आपकी सैंडबॉक्स और अप्रूवल सेटिंग के तहत फ़ाइलें एडिट करता है और कमांड तथा टेस्ट चलाता है। मॉडल 262,144 टोकन तक का कॉन्टेक्स्ट सपोर्ट करता है; एक सेशन को कितना मिलता है, यह आपके नोड के कॉन्फ़िगरेशन पर निर्भर करता है।
- **Night Shift।** इसे अपने Linux नोड पर चालू करें, फिर `/night add` से टास्क कतार में डालें। हर लोकल टास्क आपके रिव्यू और मर्ज करने के लिए एक ब्रांच छोड़ता है।
- **चैट और इमेज।** [2026-11-30 के टेस्ट](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) में एक 128 GB DGX Spark ने एक साथ दस बातचीत संभालीं। मॉडल को इमेज इनपुट देना DGX Spark पर काम करता है; AMD और Apple silicon नोड टेक्स्ट और कोड स्वीकार करते हैं।
- **आपकी स्किल्स।** Ragon, Claude Code, Gemini CLI, OpenClaw और Hermes की योग्य `SKILL.md` इंस्ट्रक्शन पढ़ता है। `ragon skill list` दिखाता है कि कौन-सी उपलब्ध हैं।

## GitHub पर Ragon को स्टार करें

जब आपका हार्डवेयर तैयार हो, तब Ragon को दोबारा ढूँढना चाहते हैं? [dreamference/ragon](https://github.com/dreamference/ragon) खोलें और **Star** चुनें।

[Ragon कुछ नहीं भेजता](https://ragon.dreamference.ai/hi/privacy/)

---

NVIDIA, DGX और DGX Spark, NVIDIA Corporation के ट्रेडमार्क हैं। AMD और Ryzen, Advanced Micro Devices, Inc. के ट्रेडमार्क हैं। Apple, Mac और macOS, Apple Inc. के ट्रेडमार्क हैं। Windows, Microsoft Corporation का ट्रेडमार्क है। Ragon इनमें से किसी भी कंपनी से संबद्ध नहीं है और इनमें से किसी ने भी Ragon का समर्थन नहीं किया है।
