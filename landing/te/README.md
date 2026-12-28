<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# మీ సొంత హార్డ్‌వేర్‌పై Anthropic, OpenAI స్థాయి AI.

Ragon ఒక కోడింగ్ ఏజెంట్, చాట్ అసిస్టెంట్. టెర్మినల్‌లో కానీ, సొంత విండో ఉన్న యాప్‌లో కానీ ఇది పనిచేస్తుంది. మీ ప్రాజెక్ట్‌ను చదివి సవరిస్తుంది, టెస్ట్‌లను రన్ చేస్తుంది. మోడల్ మీ అదుపులో ఉండే కంప్యూటర్‌పై నడుస్తుంది; దాన్ని నోడ్ అంటారు. ఆ నోడ్‌పైనే పని చేయవచ్చు, లేదా మీ నెట్‌వర్క్‌లో ఉన్న మరో కంప్యూటర్ నుంచి దానికి కనెక్ట్ కావచ్చు.

ఇది DGX Spark, AMD Ryzen AI Max+ 395 PC లేదా Apple silicon కంప్యూటర్‌ను కలిగి ఉన్న, లేదా నడపాలని ప్రణాళిక చేస్తున్న, మరియు వారి కోడ్‌ను క్లౌడ్‌కు పంపాలని కోరుకోని డెవలపర్ల కోసం ఉద్దేశించబడింది.

[**ఇన్‌స్టాల్**](#install) | [**GitHubలో Ragonకు Star ఇవ్వండి**](https://github.com/dreamference/ragon)

## Ragon ఎందుకు?

- **క్లౌడ్ ఖాతా అవసరం లేదు.** మీరు సైన్ ఇన్ అయ్యేది మీ సొంత నోడ్‌లోకి. ప్రతి టోకెనుకు ఫీజు లేదు, వినియోగ టెలిమెట్రీ కూడా లేదు. [గోప్యతా వివరాలు](https://ragon.dreamference.ai/docs/reference/privacy/).
- **వెబ్ శోధన ఐచ్ఛికం.** మీరు గానీ, ఏజెంట్ గానీ శోధన అడిగినప్పుడు, ఆ క్వెరీ ఒక సెర్చ్ ఇంజిన్‌కు వెళ్తుంది; దానిలో మీ ప్రాజెక్ట్‌లోని టెక్స్ట్ ఉండవచ్చు.
- **ఏజెంట్ కమాండ్‌ల కోసం నెట్‌వర్క్‌ను బ్లాక్ చేయండి.** Linuxలో `/airgapped on` అని టైప్ చేయండి. macOSలో టెర్మినల్‌లో `ragon airgapped default on` రన్ చేసి, ఆ తర్వాత Ragonను రీస్టార్ట్ చేయండి.
- **కనెక్షన్‌లను తనిఖీ చేయండి.** `strace` ఇన్‌స్టాల్ చేసిన Linux నోడ్‌లో, `ragon-admin audit egress` ఒక టెస్ట్ సెషన్ ఏ ఏ నెట్‌వర్క్ గమ్యస్థానాలను సంప్రదించిందో చూపిస్తుంది.
- **ఓపెన్ సోర్స్, ఉచిత వెయిట్స్.** Ragon AGPL v3 లైసెన్స్ కింద లభిస్తుంది. దీని డిఫాల్ట్ మోడల్ Qwen3.8-27B; వెయిట్స్ ఉచితంగా డౌన్‌లోడ్ చేసుకోవచ్చు.

<a name="install"></a>
## ఇన్‌స్టాల్

మోడల్‌ను నడపడానికి క్రింద మీ నోడ్‌ను ఎంచుకోండి. ఇప్పటికే నోడ్ ఉందా? క్లయింట్ కమాండ్‌ల వద్దకు వెళ్ళండి. నోడ్‌పై 44 GB ఖాళీ డిస్క్ స్థలం కోసం ముందే ఏర్పాటు చేయండి; Linux లేదా macOS నోడ్ సుమారు 20 GB మోడల్ వెయిట్స్‌ను డౌన్‌లోడ్ చేస్తుంది.

నోడ్ సెటప్‌కు అడ్మినిస్ట్రేటర్ హక్కులు అవసరం. మీరు ముందుగా [Linux మరియు macOS ఇన్‌స్టాలర్‌ను చదవవచ్చు](https://github.com/dreamference/ragon/releases/latest/download/install.sh).

### నోడ్: DGX Spark లేదా అనుకూలమైన 128 GB సిస్టమ్

DGX Sparkపై DGX OS 7 గానీ, మద్దతు ఉన్న Ubuntu 24.04 గానీ వాడండి — వాటితో Docker మరియు NVIDIA Container Toolkit కూడా కావాలి. Ubuntu 24.04పై నడిచే 128 GB AMD Ryzen AI Max+ 395 PC ఉంటే, అదే కమాండ్ రన్ చేసే ముందు గ్రాఫిక్స్ మెమరీని రిజర్వ్ చేసుకోడానికి, కర్నల్ మరియు Docker Engineను సరిచూడటానికి [AMD సెటప్ గైడ్](https://ragon.dreamference.ai/docs/nodes/amd-linux/)ను అనుసరించండి.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

సర్వర్ ప్రారంభమైందని ఇన్‌స్టాలర్ చెబితే, మీ ప్రాజెక్ట్‌లో ఒక టెర్మినల్ తెరిచి `ragon` రన్ చేయండి:

```bash
cd your-project && ragon
```

ఆ మెషీన్ నోడ్‌గా అర్హత సాధించకపోతే, ఇన్‌స్టాలర్ క్లయింట్‌ను మాత్రమే ఇన్‌స్టాల్ చేయగలదు; కాబట్టి దాని సారాంశాన్ని చదవండి.

### నోడ్: M5 లేదా అంతకంటే తర్వాత వెర్షన్ ఉన్న Apple silicon కంప్యూటర్

macOS 27.2 లేదా అంతకంటే తర్వాత వెర్షన్, అలాగే Apple Command Line Tools (`xcode-select --install`) కావాలి. దశలను ముందుగా చూడటానికి `--dry-run`ను `--role node` తర్వాత జోడించండి.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### నోడ్: AMD Ryzen AI Max+ 395 ఉన్న Windows 11 (64 GB లేదా అంతకంటే ఎక్కువ)

సంతకం లేని ప్రివ్యూ: Smart App Control ఆఫ్‌లో ఉండాలి. అడ్మినిస్ట్రేటర్‌గా తెరిచిన PowerShellలో రన్ చేయండి. కొత్త Windows నోడ్ తన మోడల్ వెయిట్స్‌ను ఒక Linux Ragon నోడ్ నుంచి పొందుతుంది ([Windows నోడ్ గైడ్](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### క్లయింట్: Linux లేదా macOS

Linux (x86-64 లేదా Arm64), లేదా macOS 12 లేదా అంతకంటే తర్వాత వెర్షన్:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### క్లయింట్: Windows 11

సంతకం లేని ప్రివ్యూ: Smart App Control ఆఫ్‌లో ఉండాలి.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

వివరాలు: [మీ మెషీన్‌కు ఏమి కావాలి](https://ragon.dreamference.ai/docs/get-started/system-requirements/), [ఇన్‌స్టాల్ గైడ్](https://ragon.dreamference.ai/docs/get-started/installation/).

## కొలవబడిన వేగాలు

| మెషీన్ | రాసే వేగం | చదివే వేగం (32K టోకెన్ల ప్రాంప్ట్) | కొలిచిన తేదీ | పద్ధతి |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | సుమారు 2190 tok/s | 2026-11-21 | [పద్ధతి](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [పద్ధతి](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [పద్ధతి](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395పై Windows 11, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [పద్ధతి](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395పై Linux, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [పద్ధతి](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

రాసే వేగం అంటే సెకనుకు జనరేట్ అయిన టోకెన్ల సంఖ్య. చదివే వేగం మోడల్ ప్రాంప్ట్‌ను ఎంత త్వరగా ప్రాసెస్ చేస్తుందో కొలుస్తుంది. ప్రతి పద్ధతి లింక్ ఆ మెషీన్ వర్క్‌లోడ్‌ను వివరిస్తుంది.

## దీనితో మీరు ఏమి చేయగలరు

- **టెర్మినల్ ఏజెంట్.** మీ శాండ్‌బాక్స్, ఆమోదం సెట్టింగ్‌ల ప్రకారం ఫైల్స్ సవరిస్తుంది, కమాండ్‌లు మరియు టెస్ట్‌లు నడుపుతుంది. మోడల్ 262,144 టోకెన్ల కాంటెక్స్ట్ వరకు మద్దతు ఇస్తుంది; ఒక సెషన్‌కు ఎంత దొరుకుతుందన్నది మీ నోడ్ కాన్ఫిగరేషన్‌పై ఆధారపడి ఉంటుంది.
- **Night Shift.** మీ Linux నోడ్‌లో దీన్ని ఎనేబుల్ చేయండి, తర్వాత `/night add`తో ఒక టాస్క్‌ను క్యూలో వేయండి. ప్రతి లోకల్ టాస్క్ మీరు రివ్యూ చేసి మర్జ్ చేసుకోవడానికి ఒక బ్రాంచ్‌ను వదిలేస్తుంది.
- **చాట్‌లు, ఇమేజెస్.** 128 GB DGX Spark [2026-11-30 టెస్ట్](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md)లో పది సమాంతర సంభాషణలను నిర్వహించింది. మోడల్‌కు ఇమేజ్ ఇన్‌పుట్ DGX Sparkపై పనిచేస్తుంది; AMD మరియు Apple silicon నోడ్‌లు టెక్స్ట్ మరియు కోడ్ స్వీకరిస్తాయి.
- **మీ స్కిల్స్.** Claude Code, Gemini CLI, OpenClaw, Hermes నుంచి అర్హత ఉన్న `SKILL.md` సూచనలను Ragon చదువుతుంది. ఏవి అందుబాటులో ఉన్నాయో `ragon skill list` చూపిస్తుంది.

## GitHubలో Ragonకు Star ఇవ్వండి

మీ హార్డ్‌వేర్ సిద్ధమైనప్పుడు Ragonను మళ్లీ సులభంగా కనుగొనాలనుకుంటున్నారా? [dreamference/ragon](https://github.com/dreamference/ragon) తెరిచి **Star** ఎంచుకోండి.

[Ragon ఏమీ పంపదు](https://ragon.dreamference.ai/te/privacy/)

---

NVIDIA, DGX, DGX Spark అనేవి NVIDIA Corporationకు చెందిన వ్యాపార చిహ్నాలు. AMD, Ryzen అనేవి Advanced Micro Devices, Inc.కు చెందిన వ్యాపార చిహ్నాలు. Apple, Mac, macOS అనేవి Apple Inc.కు చెందిన వ్యాపార చిహ్నాలు. Windows అనేది Microsoft Corporationకు చెందిన వ్యాపార చిహ్నం. Ragonకు ఈ సంస్థల్లో దేనితోనూ అనుబంధం లేదు. వీటిలో ఏ సంస్థా Ragonకు ఆమోదం తెలపలేదు.
