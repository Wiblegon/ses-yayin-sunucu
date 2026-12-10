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
  - `ses/islem.rs`: yankı giderme + gürültü bastırma + otomatik seviye (sonora + RNNoise)
  - `ses/`: kodek (Opus RESTRICTED_LOWDELAY, 64 kbps, 10 ms çerçeve), uyarlamalı jitter tamponu,
    motor (kodlama mikrofon geri çağrısında, çözme+karıştırma hoparlör geri çağrısında, sessizlikte gönderim yok,
    kişi başı kazanç %0-500 + yumuşak sınırlayıcı), aygit (cpal/WASAPI, mono'ya indirme, 48 kHz'e yeniden örnekleme)
  - `oturum.rs`: odaya katıl/host ol, üye listesi (JSON kontrol mesajları), ≤8 kişide üyeler arası doğrudan
    bağlantı, 9+ kişide host üzerinden iletim, sahte kaynaklı ses paketi reddi, host ping
  - `yayin.rs`: ekran yayını aktarımı (yayıncı → izleyiciler, akış denetimi)
  - `dosya.rs`: dosya aktarımı (onay, BLAKE3 doğrulama, kaldığı yerden devam, güvenli ad) (Faz 6)
- `crates/goruntu` — ekran yakalama, GPU ölçekleme, H.264 kodlama/çözme (Faz 5)
- `crates/test-cli` — deneme aracı
- `crates/uygulama` — masaüstü uygulaması (`OpenSpeak.exe`), Slint yazılım çizici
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
- (Yankı giderme ve gürültü bastırma artık var: bkz. Mikrofon temizleme.)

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
- (Kişi başı ses ve son girilen bilgiler artık kalıcı: bkz. Kalıcı ayarlar.)

Çalıştırma: `cargo run --release -p uygulama` (exe: `target\release\OpenSpeak.exe`)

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

## Faz 6 durumu: TAMAM (tek bilgisayarda doğrulandı, 2026-12-10)
- `cekirdek/src/dosya.rs`: kişiden kişiye doğrudan QUIC akışı, boyut sınırı yok.
  - Dosya alımı **varsayılan kapalı**; kapalıyken teklifler otomatik reddedilir ve gönderen tarafta "Dosya gönder" pasif olur
    (alım durumu üye listesinde `dosya_alir` olarak herkese duyurulur).
  - Açıkken de her dosya için alıcı onayı (10 dk içinde karar yoksa red). Bir kişiden en çok 5 bekleyen teklif.
  - Güvenlik: dosya adı temizlenir (klasör kaçışı `..\`, yasak karakterler, CON/NUL gibi adlar), dosya asla açılmaz,
    kaydedilen dosyaya "internetten indirildi" işareti (Zone.Identifier, ZoneId=3) eklenir → Windows açarken uyarır;
    .exe/.bat/.ps1/.msi/.lnk vb. için onay satırında sarı uyarı.
  - Bütünlük: gönderen BLAKE3 özetini (çok çekirdekli, bellek eşlemeli) önceden yollar, alıcı aynı özetle doğrular;
    uyuşmazsa dosya silinir.
  - Kaldığı yerden devam: yarım dosya `<klasör>\.yarim\<özet>.part` (gizli klasör). Aynı dosya tekrar gönderilince
    sadece eksik kısım gider. Aynı adda dosya varsa "ad (1).uzantı".
  - Varsayılan klasör: `İndirilenler\Ses Yayin`.
- Arayüz: sol panelde "Dosya alımı" kutusu (kapalı başlar) + açıklama; sağ tık menüsünde "📄 Dosya gönder" (çoklu seçim);
  sağ altta aktarım listesi (onay: Kabul et/Reddet, ilerleme çubuğu, hız, kalan süre, İptal, 📁 Göster, ×).
- Ölçümler (aynı makine): 1 GB 2,2 sn (~456 MB/sn ≈ 3,8 Gbit/sn), 4 GB arayüzde ~9 sn; bayt bayt aynı;
  red, kapalı alıcı, %40'ta iptal → %41'den devam testleri geçti. Gerçek hız iki kişi arasında internet yüklemesiyle sınırlı.
- Test: `cargo run --release -p test-cli -- dosya-test --mb 1024`;
  `katil ... --dosya-al` sonrası komutlar: `dosya`, `gonder <ad> <yol>`, `kabul/red/iptal <no>`, `aktarim`.
- Uygulama test kancaları: `SES_YAYIN_DOSYA_ALIMI=1`, `SES_YAYIN_DOSYA_KLASORU=<klasör>`,
  `SES_YAYIN_TEST_DOSYA=<dosya>` + `SES_YAYIN_OTOMATIK_GONDER=1`, `SES_YAYIN_OTOMATIK_KABUL=<sn>`.

## Kalıcı ayarlar: TAMAM (2026-12-10)
- `crates/uygulama/src/ayarlar.rs`, dosyalar: `%APPDATA%\ses-yayin\ayarlar.json`, `kimlik.bin`, `kilit`.
- Saklananlar: sunucu adı, takma ad, oda şifresi ("Şifreyi hatırla" açıksa), host olabilirim, dosya alımı,
  gelen dosya klasörü (odada "📁 … Değiştir"), son yayın çözünürlüğü/fps/kaynak türü, kişi başı ses (%100 olanlar hariç).
- Şifre ve kimlik Windows DPAPI ile kullanıcı hesabına bağlı şifreli (başka bilgisayara kopyalanınca açılmaz).
- Kalıcı kimlik: her açılışta aynı EndpointId → kişi sesleri kişiye göre hatırlanır (odaya gelince otomatik uygulanır).
- Aynı anda ikinci pencere açılırsa: ayarları okur ama yazmaz, geçici kimlik kullanır (aynı kimlikle iki kişi olmasın).
- Yazma güvenli (geçici dosya + yerine taşıma); ses kaydırıcısı değişiklikleri saniyede en fazla bir kez yazılır.
- Doğrulandı: iki açılışlı test (alanlar dolu geldi, şifre çözüldü, kimlikler aynı, %250 ses otomatik uygulandı),
  ikinci pencere ayrı kimlik aldı ve dosyayı değiştirmedi. **Klasör seçme penceresi fareyle denenmedi.**
- Test kancaları: `SES_YAYIN_AYAR_KLASORU=<klasör>`, `SES_YAYIN_OTOMATIK=kayitli`, `SES_YAYIN_TEST_SES=<yüzde>`,
  `SES_YAYIN_DURUM_DOSYASI=<dosya>`.

## Mikrofon temizleme: TAMAM (2026-12-10)
- `cekirdek/src/ses/islem.rs`: her 10 ms mikrofon çerçevesi temizlenir, hoparlöre giden karışım yankı referansıdır.
  - sonora 0.3 (WebRTC ses işlemenin saf Rust kopyası): yüksek geçiren süzgeç + AEC3 yankı giderme +
    gürültü bastırma (Düşük/Orta/Yüksek) + AGC2 otomatik seviye (sadece sayısal, Windows mikrofon seviyesine dokunmaz).
  - "Güçlü (yapay zekâ)": RNNoise (nnnoiseless 0.5, saf Rust) — klavye tıkırtısı gibi ani gürültüler de.
  - Varsayılan: yankı giderme açık, Güçlü gürültü bastırma, otomatik seviye açık. Ses motorunda varsayılan kapalı
    (sentetik bip testleri ham sesle çalışsın); uygulama ve `katil` açar.
- Arayüz: sol panelde MİKROFON bölümü — seviye çubuğu (temizlenmiş ses), Yankı giderme, Otomatik ses seviyesi,
  Gürültü bastırma (Kapalı/Düşük/Orta/Yüksek/Güçlü). Anında uygulanır, kalıcı kaydedilir.
- Ölçüm (`ses-islem-test`, Windows TTS konuşması + sentetik oda yankısı + fan + klavye; 20 sn):
  | ayar | gürültü↓ | yankı↓ | konuşmam | çift konuşma | süre/10 ms |
  |---|---|---|---|---|---|
  | yankı | 1 dB | 18 dB | -0,5 dB | -1,7 dB | 45 µs |
  | yankı + Orta | 11 dB | 28 dB | -0,6 dB | -1,7 dB | 50 µs |
  | yankı + Güçlü | 21 dB | 28 dB | -0,6 dB | -1,8 dB | 81 µs |
  | varsayılan (+otomatik seviye) | 15 dB | 26 dB | 0 dB | -1,8 dB | 101 µs |
  → konuşma korunuyor (çift konuşmada kesilmiyor), işlemci maliyeti tek çekirdeğin ~%1'i.
- Ayar dosyası sağlamlaştırıldı: UTF-8 BOM'lu dosya okunur; okunamayan dosya `ayarlar.bozuk.json` olarak kenara alınır.
- **Gerçek mikrofon + hoparlörle denenmedi** (bu bilgisayarda mikrofon sessizlik veriyor: Windows mikrofon izni).
- Test: `cargo run --release -p test-cli -- ses-islem-test --uzak uzak.wav --yakin yakin.wav --cikis klasor`
  (48 kHz 16 bit mono WAV; her ayarın çıktısı dinlemek için WAV olarak yazılır).

## Dağıtım: OpenSpeak kurulum dosyası (2026-12-10)
- Uygulamanın adı **OpenSpeak** (exe: `OpenSpeak.exe`, pencere başlığı, simge `crates/uygulama/simge`,
  simge üretici `kurulum/simge-uret.ps1`). Ağ protokolü adları (ALPN, DHT kaydı) uyumluluk için değişmedi.
- **Her zaman kurulum dosyasıyla dağıtılır:** `powershell -ExecutionPolicy Bypass -File kurulum\derle.ps1 -Yayinla`
  → `dagitim\OpenSpeak-Kurulum.exe` (~12 MB) üretir ve GitHub Release `v<sürüm>` olarak yükler.
  Sürüm: `Cargo.toml` → `[workspace.package] version`. Kurulum aracı: Inno Setup 6 (winget, kullanıcı kapsamı).
- Kurulum: `C:\Program Files\OpenSpeak` (yönetici izni ister), her şey tek klasörde:
  `OpenSpeak.exe`, `unins000.exe/.dat`, `veri\` (ayarlar + kimlik; kurulum kullanıcılara yazma izni verir).
  Başlat menüsü + isteğe bağlı masaüstü kısayolu, güvenlik duvarı izni (gelen bağlantı), Türkçe sihirbaz.
  Kaldırınca klasör, `veri` ve güvenlik duvarı kuralı silinir. Gelen dosyalar varsayılan `İndirilenler\OpenSpeak`.
- exe Visual C++ çalışma kitaplığını içinde taşır (`crt-static`), ek DLL/Redist gerekmez.
- exe imzasız: ilk açılışta SmartScreen "Ek bilgi → Yine de çalıştır" ister (README'de anlatıldı).
- Doğrulandı: sessiz kurulum (yönetici olmadan test klasörüne), kurulu exe açıldı, ayarlar `veri\` içine yazıldı
  (%APPDATA%'ya hiçbir şey yazılmadı), sessiz kaldırma her şeyi sildi. **Program Files'a yönetici kurulumu ve
  güvenlik duvarı kuralı elle denenmedi** (UAC onayı gerekiyor).

## Sıradaki adım1. Kullanıcı: Windows mikrofon iznini aç; uygulamayı fareyle dene (sağ tık menüsü, mik/sağır, host kutusu,
   ekran paylaşımı, dosya gönder/kabul, klasör değiştir, mikrofon ayarları); iki bilgisayar arasında dene.
2. Sonraki iş seçenekleri: mikrofon/hoparlör seçimi, bas-konuş, yayına sistem sesi, sanal LAN (oyun), yazılı sohbet, Linux.

## Bilinen eksikler / sonra
- Yayın: sesi (sistem sesi) henüz paylaşılmıyor; izleyici tarafı yazılım çözücü (4K'da ağır olabilir → ileride
  donanım çözücü + GPU çizici); izleyici yokken de kodlama sürüyor (ileride duraklatılabilir); AV1 yok.
- Yayın: farklı ekran kartında (çift GPU) kodlayıcı eşleşmesi sadece "sırayla dene" ile yapılıyor.
- DHT kaydı şifreli değil (sadece oda anahtarını bilen bulabilir ama içerik okunabilir) — ileride şifrelenebilir.
- Yazılı sohbet, optimizasyon, sanal LAN (oyun), Linux desteği.
