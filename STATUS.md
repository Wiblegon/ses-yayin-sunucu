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
- `crates/test-cli` — deneme aracı

## Faz 1 durumu: TAMAM (tek bilgisayarda doğrulandı, 2026-12-10)
Öz test sonucu: anahtar türetme ~1.5 sn (debug), DHT yazma ~5 sn, DHT okuma ~3 sn,
doğrudan P2P bağlantı, yerel ping ~0.8 ms, yanlış şifre reddedildi.
**İki farklı bilgisayar/ev arasında henüz denenmedi.**

Kullanım:
```
cargo run -p test-cli -- sifre
cargo run -p test-cli -- katil --ad "oda adi" --sifre <32 karakter> --takma-ad Arda
cargo run -p test-cli -- oz-test
```

## Sıradaki adım
1. İki ayrı internetteki bilgisayar arasında `katil` testi (ping ve doğrudan/relay yolu).
2. Faz 2: sesli oda (cpal + Opus 10 ms, QUIC datagram, jitter tamponu, kişi başı %0-500 ses).

## Bilinen eksikler / sonra
- Aynı anda iki kişi host olursa yarış durumu (Faz 4'te çözülecek).
- DHT kaydı şifreli değil (sadece oda anahtarını bilen bulabilir ama içerik okunabilir) — ileride şifrelenebilir.
- Yazılı sohbet, optimizasyon, sanal LAN (oyun), Linux desteği.
