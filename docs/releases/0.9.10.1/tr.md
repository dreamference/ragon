## Ragon 0.9.10.1

**Ragon 0.9.10.1 iki düğüm ekliyor: AMD Ryzen AI Max'li bir Windows 11 PC ve bir Apple silicon Mac (M5 Max, M5 Pro).** İkisi de diğer düğümlerle aynı modeli sunar ve ağınızdaki istemciler onları kendiliğinden bulur. Motorlar 0.9.10'dakilerle aynıdır, değişmedi.

### Neler ediniyorsunuz

- **Windows düğümü:** `install.ps1 -Role node`, düğümü PC ile birlikte, kimse oturum açmamışken bile başlayan bir Windows hizmeti olarak kurar. İstemciler onu özel bir ağda bulur, onunla eşleşir, üzerinde işler çalıştırır ve ona Night Shift görevleri verir; bir DGX Spark düğümü modelini ona kopyalayabilir (`node sync-model`, bir kesintiden sonra hash ile kaldığı yerden devam eder). Hizmet, PC'nin belleği azaldığında motoru durdurur ve bellek geri geldiğinde yeniden başlatır.
- **Apple silicon Mac düğümü:** macOS 27.2 veya sonrasında `install.sh --role node`, düğümü Mac ile birlikte, kimse oturum açmamışken bile başlayan bir sistem hizmeti olarak kurar ve modeli yerel ağınıza 8000 numaralı bağlantı noktasından sunar.
- **Her istemciden eşleştirme ve Night Shift:** Linux, macOS ve Windows istemcileri, `ragon-admin` olmadan yalnızca `ragon` ile bir düğümle eşleşir ve ona Night Shift görevleri verir.

### Güncelleme öncesi ve sonrası

1. **Güncelleme:** bir istemciyi veya Windows düğümünü `ragon update` ile güncelleyin ya da sürüm yükleyicisini yeniden çalıştırın (`install.sh`, `install.ps1`).
2. **Mac düğümü:** `install.sh --role node` komutunu yeniden çalıştırarak güncelleyin; Mac'te `ragon update` yalnızca kendi istemcinizi günceller.
3. **Elektrik kesintisinden sonra Windows düğümü:** bazı PC'ler elektrik geri geldiğinde kapalı kalır. PC'nin donanım yazılımında "restore on AC power loss" (elektrik kesintisinden sonra geri yükleme ya da başka adla aynı ayar) seçeneğini açın veya güç düğmesine bir kez basın; düğüm hizmeti ardından kimse oturum açmadan kendiliğinden başlar.

### Güvenlik

- **Düzeltildi: ağdaki bir istemci ilk hesap denetimini geçebiliyordu.** Model kapısı ile hesap hizmeti istek başlıklarını farklı okuyordu; bu yüzden ağdan gelen bir istek yerel gibi geçebiliyordu. 0.9.10'da bu açık var: her düğümü ve istemciyi güncelleyin.

### Bilinen sorunlar

- **Web araması, ses, görsel arama ve forge olmadan Windows düğümü:** düğüm modeli, işleri ve Night Shift'i sunar; bu dördü 0.9.11'de gelecek. Bir istemcinin kendi web araması çalışmaya devam eder.
- **Windows düğümü, 0.9.11'de denetlenecekler:** ağ denetimi (`ragon-admin audit egress`), görsel girdi ve yapılandırılmış çıktı ile boşta olmanın ötesindeki bellek değerleri. Orada uzun bir Work turu 191 s sürdü; düğüm için ayarlanan bir süre sınırı 0.9.11'de gelecek.
- **Mac düğümü: yalnızca model sunumu.** İş çalıştırmaz; eşleştirme, model kopyalama veya Night Shift görevi kabul etmez ve henüz telefon mesajlaşma uygulamaları, web araması, ses, görsel arama, forge veya ağ denetimi yoktur; bunlar bellek değerleriyle birlikte 0.9.11'de gelecek. Yalnızca güvenilir bir ağda kullanın: 0.9.10'un Mac motoru gibi, 8000 numaralı bağlantı noktasında oturum açmayı veya API anahtarını denetlemez.
- **Windows boşta bellek (W2)** sorunu 0.9.10'dan beri değişmedi: 32K bağlamla boşta duran bir motor, hedeften 1,1 ila 1,5 GiB fazla bellek tutar.
