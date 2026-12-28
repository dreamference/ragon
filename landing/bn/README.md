<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# আপনার নিজের হার্ডওয়্যারে Anthropic ও OpenAI-এর সমকক্ষ AI। Claude এবং Codex-এর সঙ্গে সম্পূর্ণ সামঞ্জস্যপূর্ণ।

Ragon একটি কোডিং এজেন্ট ও চ্যাট সহকারী—টার্মিনালেও চলে, আবার নিজস্ব উইন্ডো বিশিষ্ট অ্যাপ হিসেবেও চলে। এটি আপনার প্রজেক্ট পড়ে ও সম্পাদনা করে এবং টেস্ট চালায়। মডেলটি চলে এমন একটি কম্পিউটারে যার নিয়ন্ত্রণ আপনার হাতে; এই কম্পিউটারকে বলা হয় নোড। আপনি সরাসরি নোডেই কাজ করতে পারেন, অথবা আপনার নেটওয়ার্কের অন্য কম্পিউটার থেকে এর সঙ্গে যুক্ত হতে পারেন।

এটি সেই ডেভেলপারদের জন্য যারা DGX Spark, AMD Ryzen AI Max+ 395 PC বা Apple silicon কম্পিউটারের মালিক, অথবা এগুলি চালানোর পরিকল্পনা করেন, এবং যারা নিজেদের কোড কোনো ক্লাউডে পাঠাতে চান না।

[**ইনস্টল**](#install) | [**GitHub-এ Ragon-কে স্টার দিন**](https://github.com/dreamference/ragon)

## কেন Ragon

- **কোনো ক্লাউড অ্যাকাউন্ট নেই।** আপনি সাইন ইন করেন আপনার নিজের নোডে। প্রতি টোকেনের কোনো ফি নেই, ব্যবহারের টেলিমেট্রিও নেই। [গোপনীয়তার বিবরণ](https://ragon.dreamference.ai/docs/reference/privacy/)।
- **ওয়েব সার্চ ঐচ্ছিক।** আপনি বা এজেন্ট কোনো সার্চ চাইলে কোয়েরিটি একটি সার্চ ইঞ্জিনে যায়, আর তাতে আপনার প্রজেক্টের লেখা থাকতে পারে।
- **এজেন্টের কমান্ডের জন্য নেটওয়ার্ক বন্ধ করুন।** Linux-এ লিখুন `/airgapped on`। macOS-এ টার্মিনালে `ragon airgapped default on` চালান, তারপর Ragon রিস্টার্ট করুন।
- **কানেকশন যাচাই করুন।** `strace` ইনস্টল থাকা Linux নোডে `ragon-admin audit egress` দেখায় একটি টেস্ট সেশন কোন কোন নেটওয়ার্ক ঠিকানায় যোগাযোগ করেছে।
- **ওপেন সোর্স, ওয়েট বিনামূল্যে।** Ragon AGPL v3 লাইসেন্সের অধীনে। এর ডিফল্ট মডেল Qwen3.8-27B, আর ওয়েটগুলো বিনামূল্যে ডাউনলোড করা যায়।

<a name="install"></a>
## ইনস্টল

মডেল চালাতে নিচ থেকে আপনার নোড বেছে নিন। আগে থেকেই নোড আছে? তাহলে সরাসরি ক্লায়েন্ট কমান্ডে যান। নোডে 44 GB খালি ডিস্ক রাখার পরিকল্পনা করুন; Linux বা macOS নোডে প্রায় 20 GB মডেল ওয়েট ডাউনলোড হয়।

নোড সেটআপের জন্য অ্যাডমিনিস্ট্রেটর অধিকার লাগে। চাইলে আগে [Linux ও macOS ইনস্টলারটি পড়ে নিন](https://github.com/dreamference/ragon/releases/latest/download/install.sh)।

### নোড: DGX Spark বা সামঞ্জস্যপূর্ণ 128 GB সিস্টেম

DGX Spark-এ Docker ও NVIDIA Container Toolkit-এর সঙ্গে DGX OS 7 অথবা সমর্থিত Ubuntu 24.04 ব্যবহার করুন। আপনার AMD Ryzen AI Max+ 395 পিসিতে 128 GB মেমরি থাকলে এবং তাতে Ubuntu 24.04 চললে, একই কমান্ড চালানোর আগে [AMD সেটআপ গাইড](https://ragon.dreamference.ai/docs/nodes/amd-linux/) অনুসরণ করে গ্রাফিক্সের জন্য মেমরি বরাদ্দ করুন এবং কার্নেল ও Docker Engine পরীক্ষা করুন।

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

ইনস্টলার জানালে যে সার্ভার চালু হয়ে গেছে, আপনার প্রজেক্টে একটি টার্মিনাল খুলে `ragon` চালান:

```bash
cd your-project && ragon
```

মেশিনটি নোড হওয়ার যোগ্যতা না রাখলে ইনস্টলার শুধু ক্লায়েন্ট ইনস্টল করতে পারে, তাই এর সারাংশটি পড়ে নিন।

### নোড: M5 বা তার পরের Apple silicon কম্পিউটার

macOS 27.2 বা পরবর্তী সংস্করণ এবং Apple Command Line Tools (`xcode-select --install`) লাগবে। ধাপগুলো আগে দেখে নিতে `--role node`-এর পরে `--dry-run` যোগ করুন।

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### নোড: AMD Ryzen AI Max+ 395-সহ Windows 11 (64 GB বা তার বেশি)

সাইন-না-করা প্রিভিউ: Smart App Control বন্ধ থাকতে হবে। অ্যাডমিনিস্ট্রেটর হিসেবে খোলা PowerShell-এ চালান। নতুন একটি Windows নোড তার মডেল ওয়েট পায় একটি Linux Ragon নোড থেকে ([Windows নোড গাইড](https://ragon.dreamference.ai/docs/nodes/windows/))।

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### ক্লায়েন্ট: Linux বা macOS

Linux (x86-64 বা Arm64), অথবা macOS 12 বা পরবর্তী সংস্করণ:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### ক্লায়েন্ট: Windows 11

সাইন-না-করা প্রিভিউ: Smart App Control বন্ধ থাকতে হবে।

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

বিস্তারিত: [আপনার মেশিনে কী কী লাগে](https://ragon.dreamference.ai/docs/get-started/system-requirements/) এবং [ইনস্টল গাইড](https://ragon.dreamference.ai/docs/get-started/installation/)।

## পরিমাপকৃত গতি

| মেশিন | লেখার গতি | পড়ার গতি (32K-টোকেন প্রম্পট) | পরিমাপের তারিখ | পদ্ধতি |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | প্রায় 2190 tok/s | 2026-11-21 | [পদ্ধতি](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [পদ্ধতি](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [পদ্ধতি](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395-এ Windows 11, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [পদ্ধতি](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395-এ Linux, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [পদ্ধতি](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

লেখার গতি হলো প্রতি সেকেন্ডে তৈরি হওয়া টোকেনের সংখ্যা। পড়ার গতি মাপে মডেল প্রম্পট কত দ্রুত প্রসেস করে। প্রতিটি পদ্ধতি লিংকে সেই মেশিনের ওয়ার্কলোডের বর্ণনা দেওয়া আছে।

## এটি দিয়ে আপনি কী কী করতে পারেন

- **টার্মিনাল এজেন্ট।** আপনার স্যান্ডবক্স ও অনুমোদনের সেটিং মেনে এটি ফাইল এডিট করে এবং কমান্ড ও টেস্ট চালায়। মডেলটি সর্বোচ্চ 262,144 টোকেন কনটেক্সট সমর্থন করে; একটি সেশন কতটা পাবে তা নির্ভর করে আপনার নোডের কনফিগারেশনের ওপর।
- **Night Shift।** আপনার Linux নোডে এটি চালু করুন, তারপর `/night add` দিয়ে একটি টাস্ক কিউতে যোগ করুন। প্রতিটি লোকাল টাস্ক একটি ব্রাঞ্চ রেখে যায়, যা আপনি রিভিউ করে মার্জ করতে পারেন।
- **চ্যাট ও ছবি।** [2026-11-30-এর টেস্টে](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) একটি 128 GB DGX Spark একসঙ্গে দশটি কনভার্সেশন সার্ভ করেছে। মডেলে ছবি ইনপুট DGX Spark-এ কাজ করে; AMD ও Apple silicon নোড টেক্সট ও কোড নেয়।
- **আপনার স্কিল।** Ragon Claude Code, Gemini CLI, OpenClaw ও Hermes-এর যোগ্য `SKILL.md` নির্দেশনাগুলো পড়ে। `ragon skill list` দেখায় কোন কোনটি ব্যবহার করা যাবে।

## GitHub-এ Ragon-কে স্টার দিন

আপনার হার্ডওয়্যার প্রস্তুত হলে আবার Ragon খুঁজে পেতে চান? [dreamference/ragon](https://github.com/dreamference/ragon) খুলুন এবং **Star** বেছে নিন।

[Ragon কিছুই পাঠায় না](https://ragon.dreamference.ai/bn/privacy/)

---

NVIDIA, DGX ও DGX Spark হলো NVIDIA Corporation-এর ট্রেডমার্ক। AMD ও Ryzen হলো Advanced Micro Devices, Inc.-এর ট্রেডমার্ক। Apple, Mac ও macOS হলো Apple Inc.-এর ট্রেডমার্ক। Windows হলো Microsoft Corporation-এর ট্রেডমার্ক। Ragon এই কোম্পানিগুলোর কোনোটির সঙ্গে যুক্ত নয় এবং সেগুলোর কোনোটিই Ragon-কে আনুষ্ঠানিক সমর্থন দেয়নি।
