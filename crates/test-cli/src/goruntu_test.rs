//! Faz 5 yerel testi: ekranı yakala → kodla → çöz; hız, gecikme, bit hızı ölç; bir kareyi kaydet.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use goruntu::yakalama::{Kaynak, Yayin, YayinAyari, ekranlar, pencereler};
use goruntu::{Cozucu, Cozunurluk, KodluKare, simdi_us};

pub fn calistir(coz: &str, fps: u32, sure: u64, kayit: Option<String>, pencere: Option<String>) -> Result<()> {
    println!("Ekranlar:");
    for e in ekranlar() {
        println!("  {}", e.ad);
    }
    let pencere_listesi = pencereler();
    println!("Pencereler: {} tane (ilk 5):", pencere_listesi.len());
    for p in pencere_listesi.iter().take(5) {
        println!("  {}", p.ad);
    }
    let kaynak = match pencere {
        Some(ad) => pencere_listesi
            .iter()
            .find(|p| p.ad.to_lowercase().contains(&ad.to_lowercase()))
            .map(|p| p.kaynak)
            .context("pencere bulunamadı")?,
        None => Kaynak::Ekran(1),
    };
    let cozunurluk = Cozunurluk::addan(coz).context("çözünürlük: 480p/720p/1080p/2K/4K")?;

    let (tx, rx) = mpsc::channel::<KodluKare>();
    let t = Instant::now();
    let yayin = Yayin::baslat(
        YayinAyari { kaynak, cozunurluk, fps },
        Box::new(move |k| {
            let _ = tx.send(k);
        }),
    )?;
    let b = &yayin.bilgi;
    println!(
        "\nYayın başladı ({} ms): {}×{} @ {} fps, {:.1} Mbit/sn, kodlayıcı: {}{}",
        t.elapsed().as_millis(),
        b.genislik,
        b.yukseklik,
        b.fps,
        b.bit_hizi as f64 / 1e6,
        b.kodlayici,
        if b.donanim { " (donanım)" } else { "" }
    );

    let mut cozucu = Cozucu::yeni()?;
    let mut rgb = Vec::new();
    let (mut kare, mut anahtar, mut bayt, mut cozulen) = (0u64, 0u64, 0u64, 0u64);
    let mut coz_sure = Duration::ZERO;
    let mut uctan_uca = Vec::new();
    let mut ilk_anahtar_var = false;
    let mut son_boyut = (0, 0);
    let bas = Instant::now();
    let mut anahtar_istendi = false;
    while bas.elapsed() < Duration::from_secs(sure) {
        // Yarı yolda bir anahtar kare iste (yeni izleyici benzetimi).
        if !anahtar_istendi && bas.elapsed() > Duration::from_secs(sure / 2) {
            yayin.anahtar_kare_iste();
            anahtar_istendi = true;
        }
        let Ok(k) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
        kare += 1;
        bayt += k.veri.len() as u64;
        if k.anahtar {
            anahtar += 1;
            ilk_anahtar_var = true;
        }
        if !ilk_anahtar_var {
            continue;
        }
        let c = Instant::now();
        if let Some(boyut) = cozucu.coz(&k.veri, &mut rgb)? {
            coz_sure += c.elapsed();
            cozulen += 1;
            son_boyut = boyut;
            uctan_uca.push(simdi_us().saturating_sub(k.zaman_us));
        }
    }
    let s = yayin.sayaclar();
    yayin.durdur();

    let gecen = bas.elapsed().as_secs_f64();
    uctan_uca.sort_unstable();
    let orta = uctan_uca.get(uctan_uca.len() / 2).copied().unwrap_or(0);
    let kotu = uctan_uca.get(uctan_uca.len() * 95 / 100).copied().unwrap_or(0);
    println!(
        "Kodlanan {kare} kare ({:.1} fps; ekran durgunken kare gelmez), anahtar kare {anahtar}, atlanan {}",
        kare as f64 / gecen,
        s.atlanan
    );
    println!("Ortalama bit hızı: {:.2} Mbit/sn", bayt as f64 * 8.0 / gecen / 1e6);
    println!("Yakalama→kodlama gecikmesi (son kare): {:.1} ms", s.kodlama_gecikmesi_us as f64 / 1000.0);
    println!(
        "Çözülen {cozulen} kare, {}×{}; çözme ortalama {:.2} ms",
        son_boyut.0,
        son_boyut.1,
        coz_sure.as_secs_f64() * 1000.0 / cozulen.max(1) as f64
    );
    println!(
        "Yakalama→çözülmüş görüntü (ağ hariç): ortanca {:.1} ms, %95 {:.1} ms",
        orta as f64 / 1000.0,
        kotu as f64 / 1000.0
    );
    if let Some(yol) = kayit {
        if son_boyut.0 > 0 {
            bmp_yaz(&yol, son_boyut.0, son_boyut.1, &rgb)?;
            println!("Son kare kaydedildi: {yol}");
        }
    }
    if cozulen == 0 {
        anyhow::bail!("hiç kare çözülemedi");
    }
    Ok(())
}

fn bmp_yaz(yol: &str, w: u32, h: u32, rgb: &[u8]) -> Result<()> {
    let satir = (w * 3).div_ceil(4) * 4;
    let boyut = 54 + satir * h;
    let mut v = Vec::with_capacity(boyut as usize);
    v.extend_from_slice(b"BM");
    v.extend_from_slice(&boyut.to_le_bytes());
    v.extend_from_slice(&[0; 4]);
    v.extend_from_slice(&54u32.to_le_bytes());
    v.extend_from_slice(&40u32.to_le_bytes());
    v.extend_from_slice(&(w as i32).to_le_bytes());
    v.extend_from_slice(&(-(h as i32)).to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&24u16.to_le_bytes());
    v.extend_from_slice(&[0; 24]);
    for y in 0..h as usize {
        let s = &rgb[y * w as usize * 3..(y + 1) * w as usize * 3];
        for p in s.chunks_exact(3) {
            v.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        v.resize(v.len() + (satir - w * 3) as usize, 0);
    }
    std::fs::write(yol, v)?;
    Ok(())
}
