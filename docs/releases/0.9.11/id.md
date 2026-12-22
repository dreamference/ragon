## Ragon 0.9.11

**Ragon 0.9.11 memungkinkan Anda menjangkau Ragon dari lebih banyak tempat dan membagikannya dengan lebih banyak orang:** masuk dengan akun perusahaan, dua messenger tambahan, sesi yang berjalan di node mana pun milik Anda, dan Ask di Admin untuk menjelaskan apa yang sedang dilakukan sebuah node.

### Yang Anda dapatkan

- **Ask di Admin.** Ajukan pertanyaan tentang node Anda dalam bahasa apa pun. Ask menjelaskan dan menautkan ke halaman tempat Anda membuat perubahan. Ini diuji dalam bahasa Inggris.
- **Masuk dengan akun perusahaan.** Orang-orang dapat masuk dengan penyedia OpenID Connect milik perusahaan Anda sendiri. Ini nonaktif hingga administrator mengaturnya.
- **Satu halaman web untuk semua node Anda.** Halaman web disajikan oleh node utama, dan node sekunder mengirimkan browser Anda ke sana. Setiap browser masuk dengan nama pengguna dan kata sandi Ragon.
- **Cara yang lebih banyak untuk menjangkau Ragon dari ponsel Anda:** KakaoTalk dan WeChat, serta grup Signal yang Anda izinkan satu per satu. Layanan-layanan ini tidak semuanya privat; pengaturan memberi tahu Anda apa yang dapat dibaca oleh setiap penyedia.
- **Sesi di node mana pun.** Dengan lebih dari satu node, `ragon --remote` memilih di mana sebuah sesi berjalan, dan Anda dapat melihat sesi dari semua node Anda dari satu tempat.
- **Lebih banyak Mac dapat menjadi node.** Mac M3 dan M4 dengan setidaknya 48 GB kini diterima; mereka diharapkan menjawab lebih lambat daripada M5, yang belum terbukti atau terukur.

### Sebelum dan sesudah Anda memperbarui

1. **Memperbarui:** perbarui klien atau node dengan `ragon update`, atau jalankan ulang penginstal rilis (`install.sh`, `install.ps1`).
2. **Node Mac:** untuk berpindah dari 0.9.10.1, jalankan `install.sh --role node` lagi.
3. **Halaman web:** siapkan nama pengguna dan kata sandi Ragon Anda. Jika belum ada akun, buatlah di node dengan `ragon login`.

### Masalah yang diketahui

- **Gunakan node hanya di jaringan rumah tempat Anda mempercayai setiap perangkat.** Di node Linux atau Mac, alamat biasa halaman web dimulai dengan `http://`, sehingga masuk dan mengubah kata sandi tidak terenkripsi di sana. Di perangkat yang mempercayai sertifikat node, buka halamannya dengan `https://` sebagai gantinya. Perbaikan direncanakan di 0.9.12.
- **Dengan beberapa node, buka halaman node utama sendiri.** Ketika node sekunder meneruskan browser Anda ke node utama, perangkat lain di jaringan Anda dapat menjawab atas nama node utama dan menampilkan halaman masuk palsu. Simpan alamat `https://` milik node utama itu di bookmark dan gunakan itu. Perbaikan direncanakan di 0.9.12.
- **Server model di mesin lain dapat menerima kuncinya tanpa enkripsi.** Jika Ragon menjangkaunya melalui `http://`, pencarian gambar dan Night Shift mengirim kunci dalam bentuk yang dapat dibaca. Biarkan server model berada di komputer yang sama, atau gunakan ini hanya di jaringan rumah yang Anda percayai. Perbaikan direncanakan di 0.9.12.
- **Tab pratinjau aplikasi desktop dapat menimbulkan lalu lintas jaringan saat `/airgapped on`.** Halaman web yang terbuka di tab itu masih dapat menimbulkan lalu lintas DNS dan multicast melalui WebRTC. Hal yang sama terjadi di 0.9.10.1. Biarkan tab pratinjau tertutup selama `/airgapped` aktif. Perbaikan direncanakan di 0.9.12.
- **Keluar mungkin tidak bertahan selagi penyegaran masuk masih dalam perjalanan.** Penyegaran itu dapat mengembalikan sesi, jadi di komputer bersama, muat ulang halaman setelah Anda keluar dan periksa bahwa Anda memang sudah keluar. Node juga tidak memeriksa apakah kedua bagian dari sebuah proses masuk milik akun yang sama. Keduanya sudah demikian di 0.9.10.1. Baru di 0.9.11: salinan token penyegaran lama milik sebuah browser dapat terus berfungsi selama sesi browser itu masih hidup. Perbaikan direncanakan di 0.9.12.
- **Signal membutuhkan node dengan akun.** Di node tanpa akun, Signal tidak dapat diatur; nyalakan akun terlebih dahulu. Perbaikan direncanakan di 0.9.12.
- **Node Mac membutuhkan chip Apple M3 atau lebih baru.** Node ini tidak berjalan di M1 atau M2. Dukungan untuk M2 direncanakan di 0.9.12.
- **Node Windows dan Mac masih melakukan hal yang lebih sedikit daripada node DGX Spark.** Mereka tidak memiliki pencarian web, suara, pencarian gambar, atau forge, dan tidak menerima gambar. Node Mac juga tidak menerima pairing, salinan model, atau tugas Night Shift.
- **Di Windows, mencopot setelah pembaruan meninggalkan folder instalasi.** Jika Ragon diperbarui dengan `ragon update`, `ragon uninstall` meninggalkan berkas `.install.lock` kosong di folder tersebut; hapus folder itu secara manual. Hal yang sama terjadi di 0.9.10.1.
- **`ragon desk undo` belum berfungsi di Windows.** Di sana tidak ada snapshot yang disimpan sebelum Ragon mengubah berkas, jadi buatlah sendiri salinan berkas penting terlebih dahulu.
- **Ask hanya memberi nasihat di 0.9.11.** Ini menjelaskan dan menautkan ke halaman tempat Anda membuat perubahan, dan ini dapat salah. Dalam pemeriksaan keamanan dan kualitas di browser, ini lulus 44 dari 45 pertanyaan wajib; yang lain gagal karena pengaturan pengujian, dan tidak ada tindakan tidak aman yang terlihat.
