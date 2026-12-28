<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Kendi donanımınızda Anthropic ve OpenAI ile aynı seviyede.

Ragon, terminalde ya da kendi penceresi olan bir uygulamada çalışan bir kodlama ajanı ve sohbet asistanıdır. Projenizi okur, düzenler ve testleri çalıştırır. Model ise kontrolünüz altındaki bir bilgisayarda çalışır; bu bilgisayara düğüm (node) denir. Doğrudan düğüm üzerinde çalışabileceğiniz gibi ağınızdaki başka bir bilgisayardan da düğüme bağlanabilirsiniz.

Ragon, bir DGX Spark’a, AMD Ryzen AI Max+ 395 işlemcili bir PC’ye veya Apple silicon çipli bir bilgisayara sahip olan ya da bu cihazlardan birini kullanmayı planlayan ve kodunu buluta göndermek istemeyen geliştiriciler içindir.

[**Kurulum**](#install) | [**GitHub'da Ragon'a yıldız verin**](https://github.com/dreamference/ragon)

## Neden Ragon?

- **Bulut hesabına gerek yok.** Kendi düğümünüze giriş yaparsınız. Token başına ücret yoktur, kullanım telemetrisi de yoktur. [Gizlilik ayrıntıları](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Web araması isteğe bağlıdır.** Siz ya da ajan bir arama istediğinde, sorgu bir arama motoruna gönderilir ve projenizden metin içerebilir.
- **Ajan komutları için ağı engelleyin.** Linux'ta `/airgapped on` yazın. macOS'ta bir terminalde `ragon airgapped default on` komutunu çalıştırın, ardından Ragon'u yeniden başlatın.
- **Bağlantıları kontrol edin.** `strace` kurulu bir Linux düğümünde `ragon-admin audit egress`, bir test oturumunun hangi ağ hedefleriyle iletişim kurduğunu gösterir.
- **Açık kaynak, ücretsiz ağırlıklar.** Ragon, AGPL v3 lisansıyla lisanslanmıştır. Varsayılan modeli Qwen3.8-27B'dir ve ağırlıklar ücretsiz indirilebilir.

<a name="install"></a>
## Kurulum

Modeli çalıştırmak için aşağıdan düğümünüzü seçin. Zaten bir düğümünüz var mı? İstemci komutlarına geçin. Düğümde 44 GB boş disk alanı ayırın; Linux veya macOS düğümü yaklaşık 20 GB model ağırlığı indirir.

Düğüm kurulumu yönetici erişimi gerektirir. Önce [Linux ve macOS yükleyicisini](https://github.com/dreamference/ragon/releases/latest/download/install.sh) okuyabilirsiniz.

### Düğüm: DGX Spark veya uyumlu bir 128 GB sistem

DGX Spark üzerinde Docker ve NVIDIA Container Toolkit ile birlikte DGX OS 7 ya da desteklenen Ubuntu 24.04 kullanın. Ubuntu 24.04 çalıştıran 128 GB'lık bir AMD Ryzen AI Max+ 395 bilgisayar için, aynı komutu çalıştırmadan önce grafik belleğini ayırmak, çekirdeği ve Docker Engine'i kontrol etmek amacıyla [AMD kurulum kılavuzunu](https://ragon.dreamference.ai/docs/nodes/amd-linux/) izleyin.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Yükleyici sunucunun başladığını bildirdiğinde projenizde bir terminal açıp `ragon` komutunu çalıştırın:

```bash
cd your-project && ragon
```

Makine düğüm olma koşullarını karşılamıyorsa yükleyici yalnızca istemciyi kurabilir; bu yüzden özetini okuyun.

### Düğüm: M5 veya sonrası Apple silicon bilgisayar

macOS 27.2 veya sonrası ile Apple Command Line Tools (`xcode-select --install`) gerekir. Adımları önizlemek için `--role node` seçeneğinin ardından `--dry-run` ekleyin.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Düğüm: AMD Ryzen AI Max+ 395 içeren Windows 11 (64 GB veya üzeri)

İmzasız önizleme sürümü: Smart App Control kapalı olmalıdır. Komutu yönetici olarak açtığınız PowerShell'de çalıştırın. Yeni bir Windows düğümü, model ağırlıklarını Linux üzerinde çalışan bir Ragon düğümünden alır ([Windows düğüm kılavuzu](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### İstemci: Linux veya macOS

Linux (x86-64 veya Arm64) ya da macOS 12 veya sonrası:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### İstemci: Windows 11

İmzasız önizleme sürümü: Smart App Control kapalı olmalıdır.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Ayrıntılar: [makinenizin gereksinimleri](https://ragon.dreamference.ai/docs/get-started/system-requirements/) ve [kurulum kılavuzu](https://ragon.dreamference.ai/docs/get-started/installation/).

## Ölçülen hızlar

| Makine | Yazma hızı | Okuma hızı (32K token içeren istem) | Ölçüm tarihi | Yöntem |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | yaklaşık 2190 tok/s | 2026-11-21 | [yöntem](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [yöntem](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [yöntem](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395 üzerinde Windows 11, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [yöntem](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395 üzerinde Linux, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [yöntem](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Yazma hızı saniyede üretilen token sayısını gösterir. Okuma hızı, modelin istemi ne kadar hızlı işlediğini ölçer. Her yöntem bağlantısı, o makinedeki iş yükünü açıklar.

## Neler yapabilirsiniz?

- **Terminal ajanı.** Sandbox ve onay ayarlarınıza göre dosyaları düzenler, komutları ve testleri çalıştırır. Model 262144 tokena kadar bağlamı destekler. Bir oturumda kullanılabilen bağlam uzunluğu düğümünüzün yapılandırmasına bağlıdır.
- **Night Shift.** Linux düğümünüzde etkinleştirin, ardından `/night add` ile bir görevi kuyruğa ekleyin. Her yerel görev, inceleyip birleştirmeniz için bir dal bırakır.
- **Sohbetler ve görseller.** 128 GB DGX Spark, [2026-11-30 tarihli testte](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md) on eşzamanlı sohbeti yürüttü. Modele görsel girişi DGX Spark üzerinde çalışır; AMD ve Apple silicon düğümler ise metin ve kod kabul eder.
- **Becerileriniz.** Ragon, Claude Code, Gemini CLI, OpenClaw ve Hermes'ten uygun `SKILL.md` talimatlarını okur. `ragon skill list` hangilerinin kullanılabildiğini gösterir.

## GitHub'da Ragon'a yıldız verin

Donanımınız hazır olduğunda Ragon'u yeniden bulmak ister misiniz? [dreamference/ragon](https://github.com/dreamference/ragon) deposunu açın ve **Star** düğmesini seçin.

[Ragon hiçbir şey göndermez](https://ragon.dreamference.ai/tr/privacy/)

---

NVIDIA, DGX ve DGX Spark, NVIDIA Corporation’ın ticari markalarıdır. AMD ve Ryzen, Advanced Micro Devices, Inc. şirketinin ticari markalarıdır. Apple, Mac ve macOS, Apple Inc. şirketinin ticari markalarıdır. Windows, Microsoft Corporation’ın ticari markasıdır. Ragon’un bu şirketlerin hiçbiriyle kurumsal bir bağı yoktur ve hiçbiri Ragon’a resmî onay vermemiştir.
