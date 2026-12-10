//! Faz 6 testi: tek bilgisayarda iki oturum arasında dosya aktarımı.
//! 1) Alımı kapalı olana gönderme → otomatik red
//! 2) Büyük dosya → kabul, hız, BLAKE3 + bayt bayt doğrulama, "internetten indirildi" işareti
//! 3) Alıcı reddeder
//! 4) Gönderen yarıda iptal eder → aynı dosya tekrar → kaldığı yerden devam

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cekirdek::dosya::{AktarimDurumu, AktarimGorunum, Yon};
use cekirdek::oturum::{KatilmaAyari, OdaOturumu, boyut_yaz};
use cekirdek::sifre_uret;

pub async fn calistir(mb: u64) -> Result<()> {
    let kok = std::env::temp_dir().join(format!("ses-yayin-dosya-test-{}", &sifre_uret()[..6]));
    let gelen_b = kok.join("b-gelen");
    let gelen_a = kok.join("a-gelen");
    std::fs::create_dir_all(&kok)?;
    let sonuc = senaryolar(mb, &kok, &gelen_a, &gelen_b).await;
    let _ = std::fs::remove_dir_all(&kok);
    sonuc
}

async fn senaryolar(mb: u64, kok: &Path, gelen_a: &Path, gelen_b: &Path) -> Result<()> {
    let ad = format!("dosya-test-{}", &sifre_uret()[..8]);
    let sifre = sifre_uret();
    let ayar = |takma: &str, alim: bool, klasor: &Path| KatilmaAyari {
        ad: ad.clone(),
        sifre: sifre.clone(),
        takma_ad: takma.into(),
        host_olabilir: takma == "A",
        ses_aygitlari: false,
        dosya_alimi: alim,
        dosya_klasoru: klasor.to_path_buf(),
        kimlik: None,
    };
    println!("== Oda kuruluyor");
    let a = OdaOturumu::katil(ayar("A", false, gelen_a)).await?;
    let b = OdaOturumu::katil(ayar("B", true, gelen_b)).await?;
    let a_id = bekle("B'nin listede görünmesi", 15, || {
        a.uyeler().iter().any(|u| u.ad == "B" && u.dosya_alir).then_some(())
    })
    .await
    .map(|_| a.uyeler().into_iter().find(|u| u.ben).expect("ben").id)?;
    let b_id = a.uyeler().into_iter().find(|u| u.ad == "B").expect("B").id;
    bekle("A'nın B'de görünmesi (alım kapalı)", 15, || {
        b.uyeler().iter().any(|u| u.ad == "A" && !u.dosya_alir).then_some(())
    })
    .await?;
    println!("   B dosya alımı açık, A kapalı — listede doğru görünüyor");

    // Test dosyaları
    let buyuk = kok.join("buyuk test.bin");
    let t = Instant::now();
    dosya_uret(&buyuk, mb * 1024 * 1024)?;
    println!("   {} MB test dosyası üretildi ({} ms)", mb, t.elapsed().as_millis());
    let kucuk = kok.join("kucuk.txt");
    std::fs::write(&kucuk, "merhaba")?;

    // 1) Kapalı alıcı
    println!("== 1) B → A (A'nın alımı kapalı)");
    let id = b.dosya_gonder(a_id, kucuk.clone())?;
    let s = bitmesini_bekle(&b, id, 15).await?;
    match &s.durum {
        AktarimDurumu::Reddedildi(n) => println!("   OK: otomatik reddedildi ({n})"),
        d => bail!("beklenmeyen: {d:?}"),
    }
    if a.aktarimlar().iter().any(|x| x.yon == Yon::Gelen) {
        bail!("alımı kapalı olan tarafta aktarım kaydı oluştu");
    }

    // 2) Büyük dosya
    println!("== 2) A → B {} MB, kabul", mb);
    let t0 = Instant::now();
    let id = a.dosya_gonder(b_id, buyuk.clone())?;
    let gelen = onay_bekle(&b, 60).await?;
    println!(
        "   teklif B'ye ulaştı: '{}' {} ({} ms, özet hesabı dahil)",
        gelen.dosya_adi,
        boyut_yaz(gelen.boyut),
        t0.elapsed().as_millis()
    );
    let t1 = Instant::now();
    b.aktarim_karar(gelen.id, true);
    let s = bitmesini_bekle(&a, id, 600).await?;
    let sure = t1.elapsed().as_secs_f64();
    let AktarimDurumu::Tamam(_) = s.durum else { bail!("gönderen: {:?}", s.durum) };
    let g = bitmesini_bekle(&b, gelen.id, 10).await?;
    let AktarimDurumu::Tamam(yol) = g.durum else { bail!("alıcı: {:?}", g.durum) };
    println!(
        "   OK: {:.1} sn, ortalama {}/sn ({:.0} Mbit/sn) → {}",
        sure,
        boyut_yaz((s.boyut as f64 / sure) as u64),
        s.boyut as f64 * 8.0 / sure / 1e6,
        yol.display()
    );
    ayni_mi(&buyuk, &yol)?;
    println!("   OK: dosyalar bayt bayt aynı");
    let mut zone = yol.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    match std::fs::read_to_string(&zone) {
        Ok(z) if z.contains("ZoneId=3") => println!("   OK: 'internetten indirildi' işareti var"),
        _ => bail!("Zone.Identifier işareti yok"),
    }

    // 3) Red
    println!("== 3) A → B, B reddediyor");
    let id = a.dosya_gonder(b_id, kucuk.clone())?;
    let gelen = onay_bekle(&b, 15).await?;
    b.aktarim_karar(gelen.id, false);
    match bitmesini_bekle(&a, id, 15).await?.durum {
        AktarimDurumu::Reddedildi(n) => println!("   OK: gönderen 'reddedildi' gördü ({n})"),
        d => bail!("beklenmeyen: {d:?}"),
    }

    // 4) İptal + devam
    println!("== 4) A → B, %40'ta iptal, sonra tekrar gönder");
    let id = a.dosya_gonder(b_id, buyuk.clone())?;
    let gelen = onay_bekle(&b, 60).await?;
    b.aktarim_karar(gelen.id, true);
    let yari = bekle("%40", 600, || {
        a.aktarimlar().into_iter().find(|x| x.id == id).filter(|x| x.aktarilan * 10 >= x.boyut * 4).map(|x| x.aktarilan)
    })
    .await?;
    a.aktarim_iptal(id);
    let s = bitmesini_bekle(&a, id, 10).await?;
    let g = bitmesini_bekle(&b, gelen.id, 15).await?;
    println!("   iptal edildi ~{}: gönderen {:?}, alıcı {:?}", boyut_yaz(yari), s.durum, g.durum);
    let yarim = std::fs::read_dir(gelen_b.join(".yarim"))?.filter_map(|e| e.ok()).count();
    if yarim != 1 {
        bail!("yarım dosya bulunamadı");
    }
    let id = a.dosya_gonder(b_id, buyuk.clone())?;
    let gelen = onay_bekle(&b, 60).await?;
    b.aktarim_karar(gelen.id, true);
    let s = bitmesini_bekle(&a, id, 600).await?;
    let g = bitmesini_bekle(&b, gelen.id, 10).await?;
    let AktarimDurumu::Tamam(yol) = g.durum else { bail!("alıcı: {:?}", g.durum) };
    if s.devam_ofseti == 0 {
        bail!("kaldığı yerden devam etmedi (baştan gönderildi)");
    }
    println!(
        "   OK: {} sonrasından devam etti (%{:.0}), sonuç: {}",
        boyut_yaz(s.devam_ofseti),
        s.devam_ofseti as f64 * 100.0 / s.boyut as f64,
        yol.file_name().unwrap_or_default().to_string_lossy()
    );
    ayni_mi(&buyuk, &yol)?;
    println!("   OK: devam edilen dosya da bayt bayt aynı");

    b.ayril().await;
    a.ayril().await;
    println!("\nTÜM DOSYA TESTLERİ GEÇTİ");
    Ok(())
}

async fn bekle<T>(ne: &str, sn: u64, mut f: impl FnMut() -> Option<T>) -> Result<T> {
    let son = Instant::now() + Duration::from_secs(sn);
    loop {
        if let Some(v) = f() {
            return Ok(v);
        }
        if Instant::now() > son {
            bail!("zaman aşımı: {ne}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn onay_bekle(o: &OdaOturumu, sn: u64) -> Result<AktarimGorunum> {
    bekle("teklif", sn, || {
        o.aktarimlar().into_iter().find(|x| x.yon == Yon::Gelen && x.durum == AktarimDurumu::OnayBekliyor)
    })
    .await
}

async fn bitmesini_bekle(o: &OdaOturumu, id: u64, sn: u64) -> Result<AktarimGorunum> {
    bekle("aktarım sonu", sn, || o.aktarimlar().into_iter().find(|x| x.id == id && x.durum.bitti_mi())).await
}

/// Sıkıştırılamayan (rastgele benzeri) içerik.
fn dosya_uret(yol: &Path, boyut: u64) -> Result<()> {
    let mut f = std::io::BufWriter::with_capacity(4 << 20, std::fs::File::create(yol)?);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut t = vec![0u8; 1 << 20];
    let mut kalan = boyut;
    while kalan > 0 {
        for c in t.chunks_exact_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            c.copy_from_slice(&x.to_le_bytes());
        }
        let n = kalan.min(t.len() as u64) as usize;
        f.write_all(&t[..n])?;
        kalan -= n as u64;
    }
    f.flush()?;
    Ok(())
}

fn ayni_mi(a: &Path, b: &PathBuf) -> Result<()> {
    let (mut fa, mut fb) = (std::fs::File::open(a)?, std::fs::File::open(b).context("alınan dosya yok")?);
    let (mut ta, mut tb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let na = fa.read(&mut ta)?;
        let mut nb = 0;
        while nb < na {
            let n = fb.read(&mut tb[nb..na])?;
            if n == 0 {
                break;
            }
            nb += n;
        }
        if na != nb || ta[..na] != tb[..nb] {
            bail!("dosyalar farklı!");
        }
        if na == 0 {
            return Ok(());
        }
    }
}
