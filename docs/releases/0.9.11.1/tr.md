## Ragon 0.9.11.1

**Ragon 0.9.11.1, düzenleme sırasında bir dosyayı silebilen bir hatayı düzeltir.** Geri kalan her şey 0.9.11 ile aynıdır.

### Düzeltildi

- **Düzenleme artık dosyayı silmiyor.** Model, bir dosyayı kendi yoluna taşıyan bir düzenleme yazdığında Ragon dosyayı siliyor ve yine de işlemin başarılı olduğunu bildiriyordu. Artık bu normal bir düzenlemedir ve dosya yerinde kalır.
- **Düzenleme, metin kaybolmadan önce durur.** Bir düzenlemenin bir adımı, başka bir adımın yazdığı veya hâlâ ihtiyaç duyduğu içeriği değiştirecek ya da silecekse Ragon düzenlemeyi reddeder ve hiçbir şeyi değiştirmez.

### Güncellemeden önce ve sonra

1. **Ragon kullandığınız her bilgisayarı güncelleyin:** `ragon update` komutunu çalıştırın veya yükleyiciyi yeniden çalıştırın (`install.sh`, `install.ps1`).
2. **Bir oturumda dosya silindiyse güncellemeden sonra yeni bir oturum başlatın.** Güncelleme silinen dosyaları geri getirmez.

### Bilinen sorunlar

- 0.9.11 sürümünün bilinen sorunları, silinen dosya dışında bu sürüm için de geçerlidir. Ayrıntılar: [0.9.11 notları](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
