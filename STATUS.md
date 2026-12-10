# ses-yayin-sunucu — STATUS

## Amaç
Discord benzeri, merkezi sunucusuz (bir kişi host, diğerleri ona bağlanır), çok düşük gecikmeli
sesli oda + ekran paylaşımı uygulaması. Sunucuya katılım: isim + 32 karakter şifre.
Önce Windows, sonra Linux. Önerilen dil: Rust. Detay: docs/mimari.md

## Durum (2026-12-10)
- Proje klasörü ve mimari taslak oluşturuldu.
- Kuruldu (winget): Git 2.56.1, GitHub CLI 2.106.1, Rust 1.100.1 (stable-msvc), VS 2022 Build Tools (C++).
- GitHub: `Wiblegon` hesabıyla giriş yapıldı (Claude uygulamasının terminalinde; uygulama ayrı %APPDATA% kullanıyor).
- Git kimliği: Wiblegon / noreply e-posta. Repo (gizli): https://github.com/Wiblegon/ses-yayin-sunucu
- Donanım: Ryzen 7 8845HS, RTX 4060 Laptop (NVENC AV1 var), 15 GB RAM.

## Kararlar
- [ ] Dil: Rust (öneri) — kullanıcı onayı bekliyor
- [ ] Arayüz: Slint (öneri) / iced / Tauri
- [ ] Ağ: iroh (öneri)

## Sıradaki adım
1. ~~Kurulum: Git, GitHub CLI, Rust, VS Build Tools~~ (tamam)
2. ~~GitHub girişi ve repo~~ (tamam)
3. Faz 1: P2P bağlantı prototipi.

## Sonraya bırakılanlar
Yazılı sohbet, optimizasyon, sanal LAN (oyun), Linux desteği.
