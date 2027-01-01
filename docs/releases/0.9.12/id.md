## Ragon 0.9.12

**Ragon 0.9.12 memperbarui isolasi browser pada node dan laporan tugas terjadwal ke ponsel.**

### Yang Anda dapatkan

- **Saat Anda keluar dari halaman web, Anda tetap keluar.** Di 0.9.11, pembaruan sesi masuk yang masih dalam perjalanan dapat mengembalikan sesi. Batasan pembaruan sesi masuk lainnya dari 0.9.11 juga sudah diperbaiki: salinan lama token pembaruan sebuah browser berhenti berfungsi sekitar 30 detik setelah diganti, dan pembaruan yang menjawab untuk akun lain mengakhiri sesi. Gangguan singkat pada layanan akun saat halaman memperbarui sesi masuk Anda tidak membuat Anda keluar.

### Sebelum dan sesudah Anda memperbarui

- **Mesin Linux yang Anda tambahkan dengan `ragon-admin node add` kini hanya menjawab node utamanya dan dirinya sendiri.** Sebelumnya, mesin itu masih menjawab semua orang di jaringan Anda. Halaman webnya sendiri, aplikasi desktop, dan `ragon` tetap berfungsi di mesin itu sendiri. Jika Anda menambahkannya dengan 0.9.11 atau versi sebelumnya, jalankan `ragon-admin node add` lagi di node utama setelah kedua mesin memakai versi ini.
- **Browser pribadi Anda tidak disentuh di sebuah node.** Bahkan saat Anda bekerja langsung di node yang memiliki layar, sesi browser di mesin dengan file `node-id` kini selalu memakai browser bersih milik Ragon, bukan terhubung ke browser Anda sendiri.
- **Hasil tugas terjadwal hanya dikirim ke ponsel yang dipasangkan jika Anda mengaktifkannya untuk tugas itu.** Laporan otomatisasi ke ponsel kini nonaktif secara bawaan setelah pembaruan; tambahkan `bridge = true` di bagian atas `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` menampilkan id-nya) untuk setiap tugas yang harus mengirim hasil ke ponsel Anda.

### Masalah yang diketahui

- **Advisor di dua DGX Spark membaca pertanyaan panjang dengan lambat.** Advisor kini menyimpan bobotnya dalam 8 bit, yang menulis lebih cepat tetapi membaca pertanyaan sekitar 1,8 kali lebih lambat daripada 16 bit: 206 detik dibandingkan 116 detik untuk 40.000 token (dua DGX Spark, median dari sepuluh pertanyaan; [semua angka](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Rilis berikutnya memperbaikinya. Jika Anda lebih sering mengajukan pertanyaan panjang, atur `advisor_8bit_weights = false` di bawah `[features]` dalam konfigurasi Dreamference di kedua mesin, lalu jalankan `ragon-admin advisor setup` lagi di keduanya.
- **Tidak ada aplikasi desktop baru untuk Windows on Arm.** Rilis ini tidak memiliki aplikasi desktop untuk komputer Windows dengan prosesor Arm; aplikasi yang sudah Anda miliki tetap seperti semula dan tidak diubah atau dihapus. Program terminal `ragon` disertakan untuk komputer-komputer ini.
