## Ragon 0.9.11

**Ragon 0.9.11, Ragon'a daha çok yerden ulaşmanızı ve onu daha çok insanla paylaşmanızı sağlar:** şirket hesabıyla giriş, iki mesajlaşma uygulaması daha ve bir düğümün ne yaptığını açıklayan Admin'deki Ask.

### Neler ediniyorsunuz

- **Admin'de Ask.** Düğümünüz hakkında herhangi bir dilde bir soru sorun. Ask açıklar ve değişikliği yaptığınız sayfaya bağlantı verir. İngilizcede test edildi.
- **Şirket hesabıyla giriş.** Kişiler, kendi şirketinizin OpenID Connect sağlayıcısıyla masaüstü uygulamasında ve terminalde giriş yapabilir. Web sayfası yine bir Ragon kullanıcı adı ve şifre ister. Bir yönetici ayarlayana kadar kapalıdır.
- **Tüm düğümleriniz için tek bir web sayfası.** Web sayfası birincil düğüm tarafından sunulur ve ikincil bir düğüm tarayıcınızı oraya gönderir. Her tarayıcı bir Ragon kullanıcı adı ve şifresiyle giriş yapar.
- **Telefonunuzdan Ragon'a ulaşmanın daha çok yolu:** KakaoTalk ve WeChat, ve tek tek izin verdiğiniz Signal grupları. Bu hizmetlerin hepsi özel değildir; kurulum size her sağlayıcının neyi okuyabileceğini söyler.

### Güncelleme öncesi ve sonrası

1. **Güncelleme:** bir istemciyi veya düğümü `ragon update` ile güncelleyin ya da sürüm yükleyicisini yeniden çalıştırın (`install.sh`, `install.ps1`).
2. **Mac düğümü:** 0.9.10.1'den geçmek için `install.sh --role node` komutunu yeniden çalıştırın.
3. **Web sayfası:** Ragon kullanıcı adınızı ve şifrenizi hazır bulundurun. Henüz hesap yoksa, düğümde `ragon login` ile oluşturun.
4. **Daha güvenli varsayılanlar:** sandbox ve hook ayarları sıkılaştırıldı.

### Bilinen sorunlar

- **Bir düğümü yalnızca her cihaza güvendiğiniz bir ev ağında kullanın.** Bir Linux veya Mac düğümde, web sayfasının alışılmış adresi `http://` ile başlar, dolayısıyla giriş yapmak ve şifrenizi değiştirmek orada şifrelenmez. Düğümün sertifikasına güvenen bir cihazda sayfayı bunun yerine `https://` ile açın. 0.9.12'de bir düzeltme planlanıyor.
- **Birden fazla düğümle, birincil düğümün sayfasını kendiniz açın.** İkincil bir düğüm tarayıcınızı birincile aktardığında, ağınızdaki başka bir cihaz birincil adına cevap verebilir ve sahte bir giriş sayfası gösterebilir. Birincil düğümün kendi `https://` adresini yer imi olarak kaydedin ve onu kullanın. 0.9.12'de bir düzeltme planlanıyor.
- **Başka bir makinedeki bir model sunucusu anahtarını şifrelenmemiş olarak alabilir.** Ragon ona `http://` üzerinden ulaşıyorsa, görsel arama ve Night Shift anahtarı okunabilir biçimde gönderir. Model sunucusunu aynı bilgisayarda tutun ya da bunu yalnızca güvendiğiniz bir ev ağında kullanın. 0.9.12'de bir düzeltme planlanıyor.
- **Masaüstü uygulamasının önizleme sekmesi `/airgapped on` iken ağ trafiğine yol açabilir.** Bu sekmede açık olan bir web sayfası WebRTC üzerinden hâlâ DNS ve multicast trafiğine yol açabilir. 0.9.10.1'de de durum aynıdır. `/airgapped` açıkken önizleme sekmesini kapalı tutun. 0.9.12'de düzeltilmesi planlanıyor.
- **Air gap açıkken düğümünüzü belirtin.** `ragon node use <name or address>` komutunu kullanın. Hiçbir düğüm belirtilmezse istemci yine de yerel ağınızda bir düğüm arar ve isteminizi bulduğu bir düğüme gönderir. Yerel ağınızın dışında arama yapmaz. Aynı arama 0.9.10.1'de de vardır.
- **Bir oturum açma yenilemesi hâlâ yoldayken oturumu kapatmak kalıcı olmayabilir.** Yenileme oturumu geri getirebilir; bu nedenle paylaşılan bir bilgisayarda oturumu kapattıktan sonra sayfayı yeniden yükleyin ve oturumunuzun kapalı olduğunu kontrol edin. Düğüm, bir oturum açmanın iki parçasının aynı hesaba ait olup olmadığını da kontrol etmez. Her ikisi de 0.9.10.1'de zaten böyleydi. 0.9.11'de yeni: bir tarayıcının eski bir yenileme belirtecinin kopyası, o tarayıcının oturumu sürdüğü sürece çalışmaya devam edebilir. 0.9.12'de bir düzeltme planlanıyor.
- **Web sayfası henüz şirket hesabıyla girişle açılmıyor.** Şirket hesabıyla girişten sonra sayfa bir Ragon kullanıcı adı ve şifre ister. Yalnızca şirket hesabı olan biri masaüstü uygulamasını veya terminali kullanabilir. 0.9.12'de bir düzeltme planlanıyor.
- **Masaüstü uygulamasındaki Admin, şirket hesabıyla giriş yapan bir hesap için açılmaz.** Bunun yerine Admin'i web sayfasında, o hesap için belirlenmiş Ragon kullanıcı adı ve şifresiyle açın. 0.9.12'de bir düzeltme planlanıyor.
- **Masaüstü uygulaması, hesapsız bir düğümde Admin düğmesi göstermez.** 0.9.12'de bir düzeltme planlanıyor.
- **Signal, hesapları olan bir düğüm gerektirir.** Hesapsız bir düğümde Signal kurulamaz; önce hesapları açın. 0.9.12'de bir düzeltme planlanıyor.
- **Mac düğümü bir Apple M5 çip veya sonrası gerektirir.** M1, M2 veya M4 üzerinde başlamaz; M3 ise ölçülmedi. M4 ve daha eski Mac'ler istemci olarak çalışır. M4 ve M3 Mac'ler 0.9.12'de düğüm olarak geri dönecek. M2 desteği 0.9.12'de planlanıyor.
- **Mac düğümünde uzun bir istemin yanıtı yanlış bir ilk kelimeyle başlayabilir.** Bunu yaklaşık 32.000 token'lık tek bir istemde, Sinir Motoru istemi okumaya yardım ederken gördük; ne sıklıkta olduğu henüz ölçülmedi. 0.9.10.1'de de aynı motor var. 0.9.12'de bir düzeltme planlanıyor.
- **Bir Mac düğümünde kısa bir yanıt, fazladan bir `</think>` içerebilir ve ardından kendini tekrarlayabilir.** Bunu tek bir kısa soruyla yapılan bir testte gördük; yanıtın kendisi her seferinde doğruydu. 0.9.10.1'de de durum aynıdır.
- **Windows ve Mac düğümleri hâlâ bir DGX Spark düğümünden daha az yapar.** Web araması, ses, görsel arama veya forge yoktur ve görsel kabul etmez. Mac düğümü ayrıca eşleştirme, model kopyalama veya Night Shift görevi kabul etmez.
- **Bir Mac düğümü bulut görevi kabul etmez.** `ragon cloud` komutunun bir Mac düğümüne yerleştirdiği görev başarısız olarak sona erer. Bulut görevlerini bir Linux düğümünde çalıştırın.
- **Zamanlanan otomasyonlar bu sürümde yalnızca Linux'ta çalışır.** Mac ve Windows'ta masaüstü uygulaması bir otomasyon kaydeder, ancak çalıştırmaz. 0.9.12'de bir düzeltme planlanıyor.
- **Bir yanıt sırasında düğümle bağlantı sessizleşirse, istemci sonsuza kadar beklemeye devam edebilir.** macOS ve Windows'taki testlerimizde, 10 dakika sonra durdurduğumuzda hâlâ bekliyordu. Onu durdurun ve oturumu sürdürün. Bağlantı daha en başta koptuysa, sürdürülecek bir oturum olmayabilir; o durumda yeniden sorun. 0.9.10.1'de de durum aynıdır.
- **Windows'ta komutlar ve dosya değişiklikleri daha uzun sürer.** Ragon artık her komuttan önce ve sonra, her dosya değişikliğinden sonra ve yanıtın sonunda PowerShell'i başlatır. PowerShell'in yavaş başladığı bir test bilgisayarında her başlatma yaklaşık 1,8 saniye sürdü. 0.9.12'de bir düzeltme planlanıyor.
- **Windows'ta güncellemeden sonra kaldırma işlemi kurulum klasörünü geride bırakır.** Ragon `ragon update` ile güncellendiyse `ragon uninstall` o klasörde boş bir `.install.lock` dosyası bırakır; klasörü elle silin. 0.9.10.1'de de durum aynıdır.
- **`ragon desk undo` henüz Windows'ta çalışmıyor.** Orada Ragon bir dosyayı değiştirmeden önce anlık görüntü saklanmaz; bu yüzden önemli dosyaların kopyasını önce kendiniz alın.
- **Ask 0.9.11'de yalnızca tavsiye verir.** Açıklar ve değişikliği yaptığınız sayfaya bağlantı verir, ve yanılabilir. Tarayıcıdaki güvenlik ve kalite denetiminde 45 zorunlu sorudan 44'ünü geçti; diğeri test kurulumundan kaynaklı olarak başarısız oldu ve hiçbir güvensiz eylem görülmedi.
