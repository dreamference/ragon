<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Setara Anthropic dan OpenAI di perangkat milik Anda sendiri.

Ragon adalah agen pemrograman dan asisten percakapan, baik di terminal maupun di aplikasi dengan jendela tersendiri. Ia membaca dan mengedit proyek Anda serta menjalankan tes. Modelnya berjalan di komputer yang Anda kendalikan. Komputer ini disebut node. Anda dapat bekerja langsung di node itu sendiri, atau terhubung ke node dari komputer lain di jaringan Anda.

Ini ditujukan untuk pengembang yang memiliki, atau berencana menjalankan, DGX Spark, PC dengan AMD Ryzen AI Max+ 395, atau komputer Apple silicon, dan yang tidak ingin mengirim kode mereka ke cloud.

[**Instal**](#install) | [**Beri bintang Ragon di GitHub**](https://github.com/dreamference/ragon)

## Mengapa Ragon

- **Tanpa akun cloud.** Anda masuk ke node Anda sendiri. Tidak ada biaya per token maupun telemetri penggunaan. [Detail privasi](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Pencarian web bersifat opsional.** Saat Anda atau agen meminta pencarian, kueri dikirim ke mesin pencari dan dapat memuat teks dari proyek Anda.
- **Blokir jaringan untuk perintah agen.** Di Linux, ketik `/airgapped on`. Di macOS, jalankan `ragon airgapped default on` di terminal, lalu mulai ulang Ragon.
- **Periksa koneksinya.** Di node Linux dengan `strace` terpasang, `ragon-admin audit egress` menunjukkan tujuan jaringan mana saja yang dihubungi oleh sebuah sesi uji.
- **Open source, bobot gratis.** Ragon dilisensikan di bawah AGPL v3. Model bawaannya adalah Qwen3.8-27B, dan bobotnya dapat diunduh secara gratis.

<a name="install"></a>
## Instal

Untuk menjalankan model, pilih node Anda di bawah. Sudah punya node? Langsung ke perintah klien. Sediakan 44 GB ruang disk kosong di node; node Linux atau macOS mengunduh sekitar 20 GB bobot model.

Penyiapan node memerlukan akses administrator. Anda bisa [membaca penginstal Linux dan macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh) terlebih dahulu.

### Node: DGX Spark atau sistem 128 GB yang kompatibel

Di DGX Spark, gunakan DGX OS 7 atau Ubuntu 24.04 yang didukung beserta Docker dan NVIDIA Container Toolkit. Untuk PC AMD Ryzen AI Max+ 395 128 GB dengan Ubuntu 24.04, ikuti [panduan penyiapan AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) untuk mengalokasikan memori grafis serta memeriksa kernel dan Docker Engine sebelum menjalankan perintah yang sama.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Saat penginstal melaporkan bahwa server sudah berjalan, buka terminal di proyek Anda dan jalankan `ragon`:

```bash
cd your-project && ragon
```

Jika mesin tidak memenuhi syarat sebagai node, penginstal dapat memasang klien saja, jadi bacalah ringkasannya.

### Node: Komputer Apple silicon dengan M5 atau lebih baru

macOS 27.2 atau lebih baru, serta Apple Command Line Tools (`xcode-select --install`). Tambahkan `--dry-run` setelah `--role node` untuk melihat pratinjau langkah-langkahnya.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Node: Windows 11 dengan AMD Ryzen AI Max+ 395 (64 GB atau lebih)

Pratinjau tanpa tanda tangan digital: Smart App Control harus dimatikan. Jalankan di PowerShell yang dibuka sebagai administrator. Node Windows baru mendapatkan bobot modelnya dari node Ragon Linux ([panduan node Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Klien: Linux atau macOS

Linux (x86-64 atau Arm64), atau macOS 12 atau lebih baru:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Klien: Windows 11

Pratinjau tanpa tanda tangan digital: Smart App Control harus dimatikan.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Selengkapnya: [kebutuhan mesin Anda](https://ragon.dreamference.ai/docs/get-started/system-requirements/) dan [panduan instalasi](https://ragon.dreamference.ai/docs/get-started/installation/).

## Kecepatan terukur

| Mesin | Kecepatan menulis | Kecepatan membaca (prompt 32K token) | Diukur | Metode |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | sekitar 2190 tok/s | 2026-11-21 | [metode](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [metode](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [metode](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 di AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [metode](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux di AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [metode](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Kecepatan menulis menghitung token yang dihasilkan per detik. Kecepatan membaca mengukur seberapa cepat model memproses prompt. Setiap tautan metode menjelaskan beban kerja mesinnya.

## Apa yang bisa Anda lakukan dengannya

- **Agen terminal.** Ia mengedit berkas serta menjalankan perintah dan tes sesuai pengaturan sandbox dan persetujuan Anda. Model mendukung konteks hingga 262144 token; konteks yang didapat sebuah sesi bergantung pada konfigurasi node Anda.
- **Night Shift.** Aktifkan di node Linux Anda, lalu antrekan tugas dengan `/night add`. Setiap tugas lokal menyisakan sebuah cabang untuk Anda tinjau dan gabungkan.
- **Obrolan dan gambar.** DGX Spark 128 GB melayani sepuluh percakapan sekaligus dalam [pengujian 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). Input gambar ke model berfungsi di DGX Spark; node AMD dan Apple silicon menerima teks dan kode.
- **Skill Anda.** Ragon membaca instruksi `SKILL.md` yang memenuhi syarat dari Claude Code, Gemini CLI, OpenClaw, dan Hermes. `ragon skill list` menunjukkan mana saja yang tersedia.

## Beri bintang Ragon di GitHub

Ingin menemukan Ragon lagi saat perangkat keras Anda siap? Buka [dreamference/ragon](https://github.com/dreamference/ragon) dan pilih **Star**.

[Ragon tidak mengirim apa pun](https://ragon.dreamference.ai/id/privacy/)

---

NVIDIA, DGX, dan DGX Spark adalah merek dagang NVIDIA Corporation. AMD dan Ryzen adalah merek dagang Advanced Micro Devices, Inc. Apple, Mac, dan macOS adalah merek dagang Apple Inc. Windows adalah merek dagang Microsoft Corporation. Ragon tidak berafiliasi dengan perusahaan-perusahaan tersebut dan tidak mendapat dukungan resmi dari satu pun di antaranya.
