## Ragon 0.9.11.1

**Ragon 0.9.11.1 memperbaiki kesalahan yang dapat menghapus file saat pengeditan.** Selebihnya sama seperti 0.9.11.

### Diperbaiki

- **Pengeditan tidak lagi menghapus file.** Saat model menulis pengeditan yang memindahkan file ke jalurnya sendiri, Ragon menghapus file itu dan tetap melaporkan berhasil. Sekarang ini menjadi pengeditan biasa, dan file tetap ada.
- **Pengeditan berhenti sebelum teks hilang.** Jika satu langkah pengeditan akan mengganti atau menghapus hal yang ditulis atau masih diperlukan langkah lain, Ragon menolak pengeditan itu dan tidak mengubah apa pun.

### Sebelum dan sesudah memperbarui

1. **Perbarui setiap komputer tempat Anda memakai Ragon:** jalankan `ragon update`, atau jalankan lagi penginstal (`install.sh`, `install.ps1`).
2. **Jika ada file yang terhapus dalam sebuah sesi, mulai sesi baru setelah pembaruan.** Pembaruan tidak mengembalikan file yang sudah terhapus.

### Masalah yang diketahui

- Masalah yang diketahui pada 0.9.11 juga berlaku untuk versi ini, kecuali file yang terhapus. Lihat [catatan 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
