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

## Sıradaki adım
1. Kullanıcı: uygulamayı açıp sağ tık menüsünü ve mikrofonu dene; iki bilgisayar arasında dene.
2. Faz 4: host devri (host çıkınca listedeki biri devralır) + aynı anda iki host yarışı.
3. Faz 5: ekran paylaşımı.

## Bilinen eksikler / sonra
- Aynı anda iki kişi host olursa yarış durumu (Faz 4'te çözülecek).
- DHT kaydı şifreli değil (sadece oda anahtarını bilen bulabilir ama içerik okunabilir) — ileride şifrelenebilir.
- Yazılı sohbet, optimizasyon, sanal LAN (oyun), Linux desteği.
