# Mimari Plan (taslak, birlikte netleşecek)

## 1. Hedef
Discord benzeri ama sadece sesli oda + ekran paylaşımı olan, sunucu (merkez) gerektirmeyen,
düşük gecikmeli bir masaüstü uygulaması. Önce Windows, sonra Linux.

## 2. Önerilen teknoloji: Rust
| Katman | Öneri | Neden |
|---|---|---|
| Ağ (P2P) | **iroh** (QUIC + NAT delme + relay yedeği) | Port açmadan iki ev PC'sini doğrudan bağlar, şifreli, tek bağlantıda çok akış |
| Ses yakalama/çalma | **cpal** (WASAPI) | Düşük gecikmeli, Linux'ta ALSA/PipeWire'a geçer |
| Ses kodlama | **Opus** (10 ms çerçeve) | Konuşma için endüstri standardı, düşük gecikme |
| Gürültü/yankı | RNNoise (nnnoiseless) + WebRTC AEC (sonra) | |
| Ekran yakalama | **Windows Graphics Capture** (tam ekran + uygulama penceresi) | GPU tarafında yakalar, CPU yükü düşük |
| Video kodlama | **NVENC** (RTX 4060: H.264/HEVC/**AV1**), AMD AMF/Intel QSV yedeği | Donanım kodlama, CPU'yu yormaz |
| Arayüz | **Slint** veya **iced** (yerel) — alternatif Tauri | Boşta RAM/CPU "yok denecek kadar az" hedefi için yerel UI |

> Arayüz kararı: Tauri (web tabanlı) Discord görünümünü yapmayı kolaylaştırır ama WebView2 boşta ~100-150 MB RAM yer.
> Slint/iced ile boşta ~20-40 MB RAM ve ~%0 CPU hedeflenebilir. Önerim: **Slint**.

## 3. Sunucu = isim + 32 karakter şifre (merkezi sunucu yok)
- `anahtar = Argon2(isim + şifre)` → bundan iki şey türetilir:
  1. **Buluşma adresi**: bu anahtarla imzalanmış bir kayıt (pkarr / mainline DHT) → "şu an odada host kim, NodeId'si ne"
  2. **Oda şifreleme anahtarı**: şifreyi bilmeyen kişi odaya bağlanamaz, trafiği okuyamaz.
- Şifreyi bilen herkes kaydı okuyup host'a bağlanır. Bizim kiralık sunucumuza gerek kalmaz.
- Üyeler listesi ve "host olabilenler" listesi, odadaki herkesin elinde senkron tutulan imzalı bir durum dosyası.

## 4. Host mantığı
1. Odaya giren kişi buluşma kaydına bakar.
2. Kayıtta canlı bir host varsa → ona bağlanır.
3. Yoksa ve kendisi "host olabilenler" listesindeyse (varsayılan: evet) → **host olur**, kaydı kendi NodeId'si ile yazar.
4. Listede değilse → "host bekleniyor" der, host olabilen biri gelince bağlanır.
5. Host çıkarsa: listede olan ve odada en uzun süredir duran kişi yeni host olur, diğerleri otomatik geçer.
   Düzgün çıkışta ~0,4 sn, çökmede ~6 sn (5 sn kopukluk algılama). Aynı anda iki host olursa
   kimliği büyük olan küçüğe teslim olur.
6. Ayarlarda "Host olabilirim" anahtarı ile kişi kendini listeden çıkarır.

**Karar (karma model):**
- Host = oda yöneticisi (üye listesi, kim konuşuyor, kim yayında, host devri).
- **Ses:** odada ≤8 kişi varken herkes sesini herkese doğrudan gönderir (en düşük gecikme, ses ~50 KB/sn/kişi).
  8'in üstünde host ses dağıtıcısı olur (SFU: karıştırmaz, sadece iletir).
- **Yayın:** yayıncı görüntüyü doğrudan izleyicilere gönderir; host'un hattı yayından etkilenmez.

## 5. Gecikme gerçekçi hedefleri
"0" fiziksel olarak mümkün değil ama Discord'dan belirgin düşük olabilir:
| Adım | Süre |
|---|---|
| Mikrofon tamponu + Opus 10 ms çerçeve | ~10-15 ms |
| Ağ (Türkiye içi, doğrudan P2P) | ~5-30 ms |
| Jitter tamponu (uyarlamalı) | ~10-30 ms |
| Çalma tamponu | ~5-10 ms |
| **Toplam** | **~30-80 ms** (Discord tipik ~100-200 ms) |

## 6. Ses ayarları
- Birine sağ tık → ses seviyesi **%0 - %500** (kaydırıcı), sustur. Kişi bazında kalıcı kaydedilir.
- %100 üstünde patlamayı önlemek için yumuşak limiter.

## 7. Ekran paylaşımı
- Mod: **Tam ekran (varsayılan)** / Uygulama penceresi.
- Çözünürlük: 480p, 720p, 1080p, **2K (varsayılan)**, 4K.
- FPS: 15, 30, 60, 120, 144, 180. (Varsayılan önerim: 60.)
- Paylaşım yokken yakalama/kodlama tamamen kapalı → sıfır yük.
- Notlar: 4K@180 için AV1/HEVC NVENC gerekir; bit hızı ~40-80 Mbps, izleyicilerin ve host'un hattı belirler.
  Ekran tazeleme hızı 180 Hz değilse 180 fps yakalanamaz (o ekranın Hz'i kadar).

## 8. Dosya paylaşımı
- **Varsayılan kapalı** (sunucu ayarı + kişi ayarı ikisi de açık olmalı).
- Açıkken: boyut sınırı yok, doğrudan P2P QUIC akışı, kaldığı yerden devam, BLAKE3 ile bütünlük kontrolü.
- Alıcı her dosyayı **onaylamak zorunda**, dosyalar asla otomatik açılmaz/çalıştırılmaz, ayrı bir indirme klasörüne iner.
- Hız: iki tarafın internet hızı kadar (Drive/WeTransfer gibi önce yükle-sonra indir yok → tek seferde).

## 9. LAN üzerinden oyun (ileri faz)
Evet mümkün: Hamachi/ZeroTier mantığı. **Wintun** sanal ağ kartı kurulur, herkese `10.x.x.x` sanal IP verilir,
oyun paketleri aynı P2P bağlantı üzerinden taşınır. Yönetici izni ister (sanal ağ kartı kurulumu).
Bazı eski oyunlar "broadcast" ile oda aradığı için broadcast iletimi de eklenecek.

## 10. Fazlar
1. **Faz 0** – Ortam kurulumu (Git, GitHub, Rust, VS Build Tools), repo.
2. **Faz 1** – İki kişi arası P2P bağlantı + isim/şifre ile buluşma (komut satırı test).
3. **Faz 2** – Sesli oda: yakala → Opus → host → dağıt → çal, kişi başı %0-500 ses.
4. **Faz 3** – Arayüz (Discord benzeri: sol kanal/üye listesi, oda, sağ tık menüsü, ayarlar).
5. **Faz 4** – Host listesi, otomatik host devri.
6. **Faz 5** – Ekran paylaşımı (WGC + NVENC, çözünürlük/fps seçimi).
7. **Faz 6** – Dosya paylaşımı.
8. **Sonra** – Sanal LAN, sohbet (yazılı), optimizasyon, Linux.
