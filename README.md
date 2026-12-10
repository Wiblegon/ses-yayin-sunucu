# OpenSpeak

Arkadaşlarınla sesli sohbet, ekran paylaşımı ve dosya gönderme. Sunucu yok: odaya ilk giren
herkesi bağlar, sesler doğrudan birbirinize gider (gecikme çok düşük).

## İndir ve kur

1. **[En son sürümü indir](../../releases/latest)** → sayfadaki **OpenSpeak-Kurulum.exe** dosyasına tıkla.
2. İndirilen dosyayı çift tıklayıp aç.
   - "Windows bilgisayarınızı korudu" çıkarsa: **Ek bilgi** → **Yine de çalıştır**.
   - "Değişiklik yapmasına izin veriyor musunuz?" → **Evet**.
3. **Kur**'a bas. OpenSpeak açılır ve masaüstüne kısayol konur.

Uygulama `C:\Program Files\OpenSpeak` klasörüne kurulur; ayarları da aynı klasörde (`veri`) durur.
Kaldırmak için: Ayarlar → Uygulamalar → OpenSpeak → Kaldır (hiçbir şey arkada kalmaz).

## Kullanım

- Biriniz **Yeni üret** ile şifre oluşturup oda adını ve şifreyi diğerlerine göndersin.
- Herkes aynı **oda adı + şifre** ile **Katıl**'a bassın.
- Birinin sesini %0-500 arası ayarlamak için ismine **sağ tıkla**.
- Ekran paylaşmak için alttaki **💻** düğmesi (tam ekran ya da tek uygulama, 480p-4K, 15-180 fps).
- Dosya almak için soldaki **Dosya alımı** kutusunu işaretle (kapalıyken kimse sana dosya gönderemez).
- Yankı giderme ve gürültü bastırma varsayılan olarak açık (soldaki MİKROFON bölümü).

## Geliştirici notu

Rust + Slint + iroh. Kurulum dosyası üretmek: `powershell -ExecutionPolicy Bypass -File kurulum\derle.ps1`
(`-Yayinla` ile GitHub'a sürüm olarak yüklenir). Ayrıntılar: `STATUS.md`, `docs/mimari.md`.
