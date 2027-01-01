## Ragon 0.9.12

**Ragon 0.9.12, düğümlerdeki tarayıcı yalıtımını ve zamanlanmış görevlerin telefon raporlarını günceller.**

### Neler ediniyorsunuz

- **Web sayfasında oturumu kapattığınızda oturumunuz kapalı kalır.** 0.9.11'de hâlâ yolda olan bir oturum yenilemesi oturumu geri getirebiliyordu. 0.9.11'in diğer oturum yenileme sınırları da giderildi: Bir tarayıcının yenileme belirtecinin eski kopyası, değiştirildikten yaklaşık 30 saniye sonra çalışmaz olur ve başka bir hesap için yanıt veren bir yenileme oturumu sonlandırır. Sayfa oturumunuzu yenilerken hesap hizmetinin kısa süre kesilmesi oturumunuzu kapatmaz.

### Güncelleme öncesi ve sonrası

- **`ragon-admin node add` ile eklediğiniz bir Linux makinesi artık yalnızca birincil düğümüne ve kendisine yanıt verir.** Önceden ağınızdaki herkese yanıt vermeye devam ediyordu. Kendi web sayfası, masaüstü uygulaması ve `ragon` makinenin kendisinde çalışmayı sürdürür. Makineyi 0.9.11 veya daha eski bir sürümle eklediyseniz, iki makine de bu sürüme geçtikten sonra birincil düğümde `ragon-admin node add` komutunu yeniden çalıştırın.
- **Kişisel tarayıcınıza bir düğümde dokunulmaz.** Ekranlı bir düğümde doğrudan çalışsanız bile, `node-id` dosyası olan bir makinedeki tarayıcı oturumları artık kendi tarayıcınıza bağlanmak yerine her zaman Ragon'un temiz tarayıcısını kullanır.
- **Zamanlanmış görev sonuçları, eşleştirilmiş bir telefona yalnızca o görev için açarsanız gönderilir.** Otomasyonların telefon raporları güncellemeden sonra varsayılan olarak kapalıdır; sonuçlarını telefonunuza göndermesi gereken her görev için `~/.ragon/ragon-automations/<id>/ragon.toml` dosyasının başına `bridge = true` ekleyin (kimliği `ragon automations list` gösterir).

### Bilinen sorunlar

- **İki DGX Spark üzerindeki advisor uzun soruları yavaş okur.** Artık ağırlıklarını 8 bit olarak tutar; bu daha hızlı yazar ama bir soruyu 16 bite göre yaklaşık 1,8 kat daha yavaş okur: 40.000 belirteç için 116 saniyeye karşı 206 saniye (iki DGX Spark, on sorunun ortancaları; [tüm sayılar](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Sonraki sürüm bunu düzeltir. Çoğunlukla uzun sorular soruyorsanız, iki makinede de Dreamference yapılandırmasının `[features]` bölümünde `advisor_8bit_weights = false` ayarını yapın ve ikisinde de `ragon-admin advisor setup` komutunu yeniden çalıştırın.
- **Windows on Arm için yeni masaüstü uygulaması yok.** Bu sürümde Arm işlemcili Windows bilgisayarlar için masaüstü uygulaması yok; zaten sahip olduğunuz uygulama olduğu gibi kalır, değiştirilmez ve kaldırılmaz. `ragon` terminal programı bu bilgisayarlar için dahildir.
