## Ragon 0.9.10.1

**Ragon 0.9.10.1 menambahkan dua node: PC Windows 11 dengan AMD Ryzen AI Max, dan Mac Apple silicon (M5 Max, M5 Pro).** Keduanya menyajikan model yang sama dengan node lain, dan klien di jaringan Anda menemukannya sendiri. Mesinnya sama dengan 0.9.10, tanpa perubahan.

### Yang Anda dapatkan

- **Node Windows:** `install.ps1 -Role node` memasang node sebagai layanan Windows yang mulai bersama PC, meski tidak ada yang masuk. Klien menemukannya di jaringan pribadi, melakukan pairing dengannya, menjalankan job di sana, dan menyerahkan tugas Night Shift kepadanya; node DGX Spark dapat menyalin modelnya ke node ini (`sync-model`, dilanjutkan berdasarkan hash setelah terputus). Layanan ini menghentikan mesin saat memori PC menipis dan menyalakannya lagi saat memori tersedia kembali.
- **Node Mac Apple silicon:** `install.sh --role node` di macOS 27.2 atau lebih baru memasang node sebagai layanan sistem yang mulai bersama Mac, meski tidak ada yang masuk, dan menyajikan model ke jaringan lokal Anda di port 8000.
- **Pairing dan Night Shift dari setiap klien:** klien Linux, macOS, dan Windows melakukan pairing dengan node dan menyerahkan tugas Night Shift kepadanya hanya dengan `ragon`, tanpa `ragon-admin`.

### Sebelum dan sesudah Anda memperbarui

1. **Memperbarui:** perbarui klien atau node Windows dengan `ragon update`, atau jalankan ulang penginstal rilis (`install.sh`, `install.ps1`).
2. **Node Mac:** perbarui dengan menjalankan `install.sh --role node` lagi; `ragon update` di Mac hanya memperbarui klien Anda sendiri.

### Masalah yang diketahui

- **Node Windows tanpa pencarian web, suara, pencarian gambar, dan forge:** node menyajikan model, job, dan Night Shift; keempat fitur ini hadir di 0.9.11. Pencarian web milik klien sendiri tetap berfungsi.
- **Node Mac: hanya menyajikan model.** Node ini tidak menjalankan job, tidak menerima pairing, salinan model, atau tugas Night Shift, dan belum memiliki pencarian web, suara, pencarian gambar, forge, atau audit jaringan. Gunakan hanya di jaringan tepercaya: seperti mesin Mac di 0.9.10, node ini tidak memeriksa login atau kunci API di port 8000.
- **Memori Windows saat menganggur (W2)** dari 0.9.10 tidak berubah: mesin yang menganggur dengan konteks 32K memakai 1,1 hingga 1,5 GiB lebih banyak dari target.
