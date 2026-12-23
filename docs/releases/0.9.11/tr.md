## Ragon 0.9.11

**Ragon 0.9.11, Ragon'a daha çok yerden ulaşmanızı ve onu daha çok insanla paylaşmanızı sağlar:** şirket hesabıyla giriş, iki mesajlaşma uygulaması daha ve bir düğümün ne yaptığını açıklayan Admin'deki Ask.

### Neler ediniyorsunuz

- **Admin'de Ask.** Düğümünüz hakkında herhangi bir dilde bir soru sorun. Ask açıklar ve değişikliği yaptığınız sayfaya bağlantı verir. İngilizcede test edildi.
- **Şirket hesabıyla giriş.** Kişiler kendi şirketinizin OpenID Connect sağlayıcısıyla giriş yapabilir. Bir yönetici ayarlayana kadar kapalıdır.
- **Tüm düğümleriniz için tek bir web sayfası.** Web sayfası birincil düğüm tarafından sunulur ve ikincil bir düğüm tarayıcınızı oraya gönderir. Her tarayıcı bir Ragon kullanıcı adı ve şifresiyle giriş yapar.
- **Telefonunuzdan Ragon'a ulaşmanın daha çok yolu:** KakaoTalk ve WeChat, ve tek tek izin verdiğiniz Signal grupları. Bu hizmetlerin hepsi özel değildir; kurulum size her sağlayıcının neyi okuyabileceğini söyler.

### Güncelleme öncesi ve sonrası

1. **Güncelleme:** bir istemciyi veya düğümü `ragon update` ile güncelleyin ya da sürüm yükleyicisini yeniden çalıştırın (`install.sh`, `install.ps1`).
2. **Mac düğümü:** 0.9.10.1'den geçmek için `install.sh --role node` komutunu yeniden çalıştırın.
3. **Web sayfası:** Ragon kullanıcı adınızı ve şifrenizi hazır bulundurun. Henüz hesap yoksa, düğümde `ragon login` ile oluşturun.

### Bilinen sorunlar

- **Bir düğümü yalnızca her cihaza güvendiğiniz bir ev ağında kullanın.** Bir Linux veya Mac düğümde, web sayfasının alışılmış adresi `http://` ile başlar, dolayısıyla giriş yapmak ve şifrenizi değiştirmek orada şifrelenmez. Düğümün sertifikasına güvenen bir cihazda sayfayı bunun yerine `https://` ile açın. 0.9.12'de bir düzeltme planlanıyor.
- **Birden fazla düğümle, birincil düğümün sayfasını kendiniz açın.** İkincil bir düğüm tarayıcınızı birincile aktardığında, ağınızdaki başka bir cihaz birincil adına cevap verebilir ve sahte bir giriş sayfası gösterebilir. Birincil düğümün kendi `https://` adresini yer imi olarak kaydedin ve onu kullanın. 0.9.12'de bir düzeltme planlanıyor.
- **Başka bir makinedeki bir model sunucusu anahtarını şifrelenmemiş olarak alabilir.** Ragon ona `http://` üzerinden ulaşıyorsa, görsel arama ve Night Shift anahtarı okunabilir biçimde gönderir. Model sunucusunu aynı bilgisayarda tutun ya da bunu yalnızca güvendiğiniz bir ev ağında kullanın. 0.9.12'de bir düzeltme planlanıyor.
- **Masaüstü uygulamasının önizleme sekmesi `/airgapped on` iken ağ trafiğine yol açabilir.** Bu sekmede açık olan bir web sayfası WebRTC üzerinden hâlâ DNS ve multicast trafiğine yol açabilir. 0.9.10.1'de de durum aynıdır. `/airgapped` açıkken önizleme sekmesini kapalı tutun. 0.9.12'de düzeltilmesi planlanıyor.
- **Bir oturum açma yenilemesi hâlâ yoldayken oturumu kapatmak kalıcı olmayabilir.** Yenileme oturumu geri getirebilir; bu nedenle paylaşılan bir bilgisayarda oturumu kapattıktan sonra sayfayı yeniden yükleyin ve oturumunuzun kapalı olduğunu kontrol edin. Düğüm, bir oturum açmanın iki parçasının aynı hesaba ait olup olmadığını da kontrol etmez. Her ikisi de 0.9.10.1'de zaten böyleydi. 0.9.11'de yeni: bir tarayıcının eski bir yenileme belirtecinin kopyası, o tarayıcının oturumu sürdüğü sürece çalışmaya devam edebilir. 0.9.12'de bir düzeltme planlanıyor.
- **Signal, hesapları olan bir düğüm gerektirir.** Hesapsız bir düğümde Signal kurulamaz; önce hesapları açın. 0.9.12'de bir düzeltme planlanıyor.
- **Mac düğümü bir Apple M5 çip veya sonrası gerektirir.** M1, M2 veya M4 üzerinde başlamaz; M3 ise ölçülmedi. M4 ve daha eski Mac'ler istemci olarak çalışır. M4 ve M3 Mac'ler 0.9.12'de düğüm olarak geri dönecek. M2 desteği 0.9.12'de planlanıyor.
- **Mac düğümünde uzun bir istemin yanıtı yanlış bir ilk kelimeyle başlayabilir.** Bunu yaklaşık 32.000 token'lık tek bir istemde, Sinir Motoru istemi okumaya yardım ederken gördük; ne sıklıkta olduğu henüz ölçülmedi. 0.9.10.1'de de aynı motor var. 0.9.12'de bir düzeltme planlanıyor.
- **Windows ve Mac düğümleri hâlâ bir DGX Spark düğümünden daha az yapar.** Web araması, ses, görsel arama veya forge yoktur ve görsel kabul etmez. Mac düğümü ayrıca eşleştirme, model kopyalama veya Night Shift görevi kabul etmez.
- **Windows'ta güncellemeden sonra kaldırma işlemi kurulum klasörünü geride bırakır.** Ragon `ragon update` ile güncellendiyse `ragon uninstall` o klasörde boş bir `.install.lock` dosyası bırakır; klasörü elle silin. 0.9.10.1'de de durum aynıdır.
- **`ragon desk undo` henüz Windows'ta çalışmıyor.** Orada Ragon bir dosyayı değiştirmeden önce anlık görüntü saklanmaz; bu yüzden önemli dosyaların kopyasını önce kendiniz alın.
- **Ask 0.9.11'de yalnızca tavsiye verir.** Açıklar ve değişikliği yaptığınız sayfaya bağlantı verir, ve yanılabilir. Tarayıcıdaki güvenlik ve kalite denetiminde 45 zorunlu sorudan 44'ünü geçti; diğeri test kurulumundan kaynaklı olarak başarısız oldu ve hiçbir güvensiz eylem görülmedi.
