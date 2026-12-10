# ses-yayin-sunucu — STATUS

## Amaç
Discord benzeri, merkezi sunucusuz (bir kişi host, diğerleri ona bağlanır), çok düşük gecikmeli
sesli oda + ekran paylaşımı uygulaması. Sunucuya katılım: isim + 32 karakter şifre.
Önce Windows, sonra Linux. Detay: docs/mimari.md

## Ortam
- Git 2.56.1, GitHub CLI 2.106.1, Rust 1.100.1 (stable-msvc), VS 2022 Build Tools (C++) — winget ile kuruldu.
- GitHub: `Wiblegon` (giriş Claude uygulamasının terminalinde yapıldı; uygulama ayrı %APPDATA% kullanıyor).
- Repo (gizli): https://github.com/Wiblegon/ses-yayin-sunucu
- Donanım: Ryzen 7 8845HS, RTX 4060 Laptop (NVENC AV1), 15 GB RAM.

## Kararlar
- [x] Dil: Rust
- [x] Arayüz: Slint
- [x] Ağ: iroh 1.6 (QUIC, NAT delme, relay yedeği)
- [x] Buluşma: sunucusuz — isim+şifre → Argon2id → anahtar → mainline DHT (pkarr 9) kaydı
- [x] Ses: karma — ≤8 kişi herkes herkese doğrudan, daha kalabalıkta host dağıtır
- [x] Yayın: yayıncıdan izleyicilere doğrudan; tüm fps seçenekleri açık (varsayılan 60), taşımazsa kullanıcı düşürür

## Kod yapısı
- `crates/cekirdek` — kütüphane
  - `oda.rs`: ad+şifre → buluşma anahtarı + doğrulama anahtarı (Argon2id 64 MiB), şifre üretici
  - `bulusma.rs`: DHT'ye "host=<id>" kaydı yaz/oku, 60 sn yenileme, 150 sn sonra eskimiş sayılır
  - `ag.rs`: iroh düğümü, bağlanınca TLS oturumuna bağlı şifre kanıtı (yanlış şifre → kod 1 ile red), ping, yol bilgisi
  - `ses/`: kodek (Opus RESTRICTED_LOWDELAY, 64 kbps, 10 ms çerçeve), uyarlamalı jitter tamponu,
    motor (kodlama mikrofon geri çağrısında, çözme+karıştırma hoparlör geri çağrısında, sessizlikte gönderim yok,
    kişi başı kazanç %0-500 + yumuşak sınırlayıcı), aygit (cpal/WASAPI, mono'ya indirme, 48 kHz'e yeniden örnekleme)
  - `oturum.rs`: odaya katıl/host ol, üye listesi (JSON kontrol mesajları), ≤8 kişide üyeler arası doğrudan
    bağlantı, 9+ kişide host üzerinden iletim, sahte kaynaklı ses paketi reddi, host ping
  - `yayin.rs`: ekran yayını aktarımı (yayıncı → izleyiciler, akış denetimi)
- `crates/goruntu` — ekran yakalama, GPU ölçekleme, H.264 kodlama/çözme (Faz 5)
- `crates/test-cli` — deneme aracı
- `crates/uygulama` — masaüstü uygulaması (`ses-yayin.exe`), Slint yazılım çizici
  - `ui/ana.slint`: giriş ekranı, Discord benzeri oda (sol üye listesi, kutucuklar, konuşma halkası,
    davet 🔗, alt panel mik/sağır/ayrıl), sağ tık → ses %0-500 kaydırıcı
  - `src/main.rs`: tokio (2 iş parçacığı) + 120 ms'de bir durum okuma, sadece değişen satır güncellenir
  - Test kancaları: `SES_YAYIN_OTOMATIK="ad|sifre|takma"` otomatik katılım, `SES_YAYIN_GORUNTU=<klasör>` ekran görüntüsü (BMP)
- Not: libopus derlemesi için `.cargo/config.toml` içinde VS Build Tools'un CMake yolu tanımlı.

## Faz 1 durumu: TAMAM (tek bilgisayarda doğrulandı, 2026-12-10)
Öz test sonucu: anahtar türetme ~1.5 sn (debug), DHT yazma ~5 sn, DHT okuma ~3 sn,
doğrudan P2P bağlantı, yerel ping ~0.8 ms, yanlış şifre reddedildi.
**İki farklı bilgisayar/ev arasında henüz denenmedi.**

## Faz 2 durumu: TAMAM (tek bilgisayarda simülasyonla doğrulandı, 2026-12-10)
- `ses-oz-test --kisi 3/4/10`: tüm bipler duyuldu, ağ+jitter gecikmesi ~20 ms (aynı makine),
  %300 kazanç tam 3x; 10 kişide host üzerinden dağıtım çalıştı.
- `cihazlar`: mikrofon (AMD Microphone Array) ve hoparlör (Realtek) açıldı, ama mikrofondan
  ~-120 dBFS (tam sessizlik) geldi → Windows mikrofon gizlilik izni / sessize alma kontrol edilmeli.
- **Gerçek mikrofonla ve iki ayrı bilgisayar arasında henüz denenmedi.**
- Yankı giderme ve gürültü bastırma yok → şimdilik kulaklık önerilir.

Kullanım (release önerilir):
```
cargo run --release -p test-cli -- sifre
cargo run --release -p test-cli -- katil --ad "oda adi" --sifre <32 karakter> --takma-ad Arda
   (komutlar: liste | ses <ad> <0-500> | mik | sagir | cik)
cargo run --release -p test-cli -- cihazlar
cargo run --release -p test-cli -- ses-oz-test --kisi 3
cargo run --release -p test-cli -- oz-test
```

## Faz 3 durumu: TAMAM (2026-12-10)
- İki uygulama penceresi aynı bilgisayarda otomatik katıldı: host misafiri, misafir host'u gördü,
  doğrudan P2P, bildirimler çalışıyor (ekran görüntüleriyle doğrulandı).
- Ölçüm (sürüm derlemesi, odada, 2 kişi): RAM ~46 MB (özel bellek 14 MB), boşta CPU ~%0,05.
  OpenGL çiziciyle giriş ekranı 76 MB idi → yazılım çiziciye geçildi.
- **Doğrulanmadı:** sağ tık ses menüsü ve mik/sağır düğmeleri gözle denenmedi (fareyle test edilmeli).
- Eksik: kişi başı ses ayarı ve son girilen ad/takma ad kalıcı kaydedilmiyor.

Çalıştırma: `cargo run --release -p uygulama` (exe: `target\release\ses-yayin.exe`)

## Faz 4 durumu: TAMAM (2026-12-10)
- QUIC boşta zaman aşımı 5 sn, canlılık paketi 1 sn → kopan taraf ~5 sn'de fark edilir.
- Her bağlantının ilk kontrol mesajı: `Merhaba{host_olabilir}` (host arıyorum) ya da `Es` (üyeler arası).
- Host olabilenler: herkes varsayılan olarak listede, odadayken kapatıp açabilir (`HostOlabilir` mesajı).
- Halef: katılma sırasına göre host olabilir işaretli ilk üye. Düzgün çıkışta host `HostDegisti(halef)` yollar.
- Çakışma: host DHT'de başka canlı host görürse, kimliği büyük olan küçüğe teslim olur ve üyelerini yönlendirir.
- `devir-test` sonuçları: düzgün çıkış devri 364 ms, çökme devri ~6 sn (5 sn algılama dahil),
  iki host çakışması 7 sn'de çözüldü, host olamayan üye bekledi ve yeni host'a 3,8 sn'de bağlandı.
- Arayüz: "HOST OLABİLENLER" bölümü (👑 şu anki host) ve "Ben de host olabilirim" kutusu; iki pencereyle
  host süreci öldürülünce misafirin host olduğu ekran görüntüsüyle doğrulandı.
- Not: host olamayan biri boş odaya girerse giriş ekranında "Bağlanılıyor..." durumunda bekler.

## Faz 5 durumu: TAMAM (tek bilgisayarda doğrulandı, 2026-12-10)
- Yeni crate `crates/goruntu`:
  - `yakalama.rs`: Windows Graphics Capture (windows-capture 2.0.1), ekran ya da pencere, imleç dahil,
    sarı çerçevesiz; kodlayıcı ayrı iş parçacığında. Kaynak pencere kapanınca yayın durur.
  - `islemci.rs`: GPU'da ölçekleme + BGRA→NV12 (D3D11 Video Processor), en-boy korunur (pencere boyutu değişirse
    siyah kenarlık), 6 dokuluk havuz. İşlemciye kopya yok.
  - `mf.rs`: donanım H.264 (Media Foundation async MFT; NVENC/AMF/QSV sırayla denenir), düşük gecikme, CBR,
    B-kare yok, anahtar kare istek üzerine. Bu makinede AMD MFT açılmadı (E_OUTOFMEMORY), NVIDIA çalıştı.
  - `yazilim.rs`: yedek OpenH264 kodlayıcı (`GORUNTU_YAZILIM=1` ile zorlanabilir). `cozucu.rs`: OpenH264 çözücü → RGB.
  - `ayar.rs`: 2K (varsayılan)/4K/1080p/720p/480p, 15/30/60 (varsayılan)/120/144/180 fps; kaynaktan büyük
    seçilirse büyütmez; bit hızı çözünürlük×fps'e göre (2K60 ≈ 15 Mbit/sn, en fazla 100).
- `cekirdek/src/yayin.rs`: yayıncı her izleyiciye ayrı QUIC akışıyla doğrudan gönderir. İzleyici her kareyi onaylar;
  yolda ~200 ms'den fazla kare birikirse o izleyiciye kare atlanır ve anahtar kareyle devam edilir (gecikme birikmez).
  Yayın bilgisi üye listesinde (`UyeOzet.yayin`) herkese duyurulur; host değişince yeni host'a tekrar bildirilir.
- Arayüz: alt panelde 💻 → "Ekran paylaş" paneli (Tam ekran/Uygulama, ekran/pencere listesi, çözünürlük, fps),
  yayındayken canlı sayaçlar (fps, Mbit/sn, izleyici, kodlayıcı) ve "Yayını durdur". Yayın yapanın kutusunda
  CANLI rozeti + "Yayını izle"; izlerken ana alanda büyük görüntü (oran korunur) + ✕.
- Ölçümler (aynı makine, 1080p ekran, NVENC):
  - yakalama→kodlama ~4-8 ms; yakalama→çözülmüş görüntü (ağ hariç) ortanca 7-10 ms
  - `yayin-test`: 4 izleyici, uçtan uca (ağ dahil, yerel) ortanca ~10 ms, %95 ~14 ms, 0 kare atlandı
  - yazılım kodlayıcıyla 1080p: ~60 ms gecikme, ~26 fps (sadece yedek)
  - uygulamada yayın yaparken: CPU ~%0,4, RAM ~104 MB; izlerken: CPU ~%2,4 (yazılım çözme + çizim), RAM ~88 MB
- Not: WGC sadece ekran değişince kare verir; testlerde ekran az değiştiği için ~30 fps görüldü.
  Yüksek fps (120-180) gerçek hareketli içerikle henüz ölçülmedi.

Test komutları:
```
cargo run --release -p test-cli -- goruntu-test --coz 2K --fps 60 --sure 6 [--pencere <ad>] [--kayit kare.bmp]
cargo run --release -p test-cli -- yayin-test --coz 2K --fps 60 --izleyici 2
```
Uygulama test kancaları: `SES_YAYIN_OTOMATIK_YAYIN=1` (odaya girince 1. ekranı paylaşır, `panel` = sadece panel),
`SES_YAYIN_OTOMATIK_IZLE=1` (yayın açan biri olunca izler).

## Sıradaki adım
1. Kullanıcı: uygulamayı fareyle dene (sağ tık menüsü, mik/sağır, host kutusu, ekran paylaşımı); iki bilgisayar arasında dene.
2. Faz 6: dosya paylaşımı (varsayılan kapalı, sınırsız boyut, alıcı onayı, BLAKE3 doğrulama, kaldığı yerden devam).

## Bilinen eksikler / sonra
- Yayın: sesi (sistem sesi) henüz paylaşılmıyor; izleyici tarafı yazılım çözücü (4K'da ağır olabilir → ileride
  donanım çözücü + GPU çizici); izleyici yokken de kodlama sürüyor (ileride duraklatılabilir); AV1 yok.
- Yayın: farklı ekran kartında (çift GPU) kodlayıcı eşleşmesi sadece "sırayla dene" ile yapılıyor.
- DHT kaydı şifreli değil (sadece oda anahtarını bilen bulabilir ama içerik okunabilir) — ileride şifrelenebilir.
- Yazılı sohbet, optimizasyon, sanal LAN (oyun), Linux desteği.
