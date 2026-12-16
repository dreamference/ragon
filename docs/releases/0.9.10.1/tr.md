## Ragon 0.9.10.1

**Ragon 0.9.10.1 iki düğüm ekliyor: AMD Ryzen AI Max'li bir Windows 11 PC ve bir Apple silicon Mac (M5 Max, M5 Pro).** İkisi de diğer düğümlerle aynı modeli sunar ve ağınızdaki istemciler onları kendiliğinden bulur. Motorlar 0.9.10'dakilerle aynıdır, değişmedi.

### Neler ediniyorsunuz

- **Windows düğümü:** `install.ps1 -Role node`, düğümü PC ile birlikte, kimse oturum açmamışken bile başlayan bir Windows hizmeti olarak kurar. İstemciler onu özel bir ağda bulur, onunla eşleşir, üzerinde işler çalıştırır ve ona Night Shift görevleri verir; bir DGX Spark düğümü modelini ona kopyalayabilir (`sync-model`, bir kesintiden sonra hash ile kaldığı yerden devam eder). Hizmet, PC'nin belleği azaldığında motoru durdurur ve bellek geri geldiğinde yeniden başlatır.
- **Apple silicon Mac düğümü:** macOS 27.2 veya sonrasında `install.sh --role node`, düğümü Mac ile birlikte, kimse oturum açmamışken bile başlayan bir sistem hizmeti olarak kurar ve modeli yerel ağınıza 8000 numaralı bağlantı noktasından sunar.
- **Her istemciden eşleştirme ve Night Shift:** Linux, macOS ve Windows istemcileri, `ragon-admin` olmadan yalnızca `ragon` ile bir düğümle eşleşir ve ona Night Shift görevleri verir.

### Güncelleme öncesi ve sonrası

1. **Güncelleme:** bir istemciyi veya Windows düğümünü `ragon update` ile güncelleyin ya da sürüm yükleyicisini yeniden çalıştırın (`install.sh`, `install.ps1`).
2. **Mac düğümü:** `install.sh --role node` komutunu yeniden çalıştırarak güncelleyin; Mac'te `ragon update` yalnızca kendi istemcinizi günceller.

### Bilinen sorunlar

- **Web araması, ses, görsel arama ve forge olmadan Windows düğümü:** düğüm modeli, işleri ve Night Shift'i sunar; bu dördü 0.9.11'de gelecek. Bir istemcinin kendi web araması çalışmaya devam eder.
- **Mac düğümü: yalnızca model sunumu.** İş çalıştırmaz; eşleştirme, model kopyalama veya Night Shift görevi kabul etmez ve henüz web araması, ses, görsel arama, forge veya ağ denetimi yoktur. Yalnızca güvenilir bir ağda kullanın: 0.9.10'un Mac motoru gibi, 8000 numaralı bağlantı noktasında oturum açmayı veya API anahtarını denetlemez.
- **Windows boşta bellek (W2)** sorunu 0.9.10'dan beri değişmedi: 32K bağlamla boşta duran bir motor, hedeften 1,1 ila 1,5 GiB fazla bellek tutar.
