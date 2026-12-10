//! Faz 5 ağ testi: bir oturum ekranını paylaşır, diğerleri izler.
//! Aynı bilgisayarda olduğu için saatler ortak: uçtan uca gecikme doğrudan ölçülür.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cekirdek::oturum::{KatilmaAyari, OdaOturumu};
use cekirdek::sifre_uret;
use cekirdek::yayin::YayinOzeti;
use goruntu::yakalama::{Kaynak, Yayin, YayinAyari};
use goruntu::{Cozucu, Cozunurluk, simdi_us};

pub async fn calistir(coz: &str, fps: u32, sure: u64, izleyici: usize) -> Result<()> {
    let cozunurluk = Cozunurluk::addan(coz).context("çözünürlük: 480p/720p/1080p/2K/4K")?;
    let ad = format!("yayin-{}", &sifre_uret()[..8]);
    let sifre = sifre_uret();
    let katil = |takma: String| {
        let (ad, sifre) = (ad.clone(), sifre.clone());
        async move {
            OdaOturumu::katil(KatilmaAyari { ad, sifre, takma_ad: takma, host_olabilir: true, ses_aygitlari: false, dosya_alimi: false, dosya_klasoru: cekirdek::oturum::varsayilan_dosya_klasoru(), kimlik: None })
                .await
        }
    };
    let yayinci = katil("Yayinci".into()).await?;
    let mut izleyiciler = Vec::new();
    for i in 0..izleyici {
        izleyiciler.push(katil(format!("Izleyici{}", i + 1)).await?);
    }
    println!("{} kişi odada", izleyici + 1);
    let t = Instant::now();
    while izleyiciler.iter().any(|o| o.uyeler().len() != izleyici + 1) {
        if t.elapsed() > Duration::from_secs(15) {
            bail!("herkes birbirini görmedi");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Yayını başlat: kodlanan kareler doğrudan ağ katmanına.
    let verici_yuva: Arc<std::sync::Mutex<Option<cekirdek::yayin::YayinVerici>>> = Default::default();
    let yuva = verici_yuva.clone();
    let yayin = tokio::task::block_in_place(|| {
        Yayin::baslat(
            YayinAyari { kaynak: Kaynak::Ekran(1), cozunurluk, fps },
            Box::new(move |k| {
                if let Some(v) = &*yuva.lock().expect("kilit") {
                    v.kare_gonder(k.veri, k.anahtar, k.zaman_us);
                }
            }),
        )
    })?;
    let b = yayin.bilgi.clone();
    println!(
        "Yayın: {}×{} @ {} fps, {:.1} Mbit/sn, {}",
        b.genislik,
        b.yukseklik,
        b.fps,
        b.bit_hizi as f64 / 1e6,
        b.kodlayici
    );
    let verici = yayinci.yayin_baslat(YayinOzeti { genislik: b.genislik, yukseklik: b.yukseklik, fps: b.fps });
    let tetik = yayin.anahtar_kare_tetigi();
    verici.anahtar_kare_tetigi(move || tetik());
    *verici_yuva.lock().expect("kilit") = Some(verici);

    // İzleyiciler yayını listede görsün, sonra izlemeye başlasın.
    let yayinci_id = yayinci.ben();
    let t = Instant::now();
    while izleyiciler.iter().any(|o| !o.uyeler().iter().any(|u| u.id == yayinci_id && u.yayin.is_some())) {
        if t.elapsed() > Duration::from_secs(10) {
            bail!("yayın duyurusu izleyicilere ulaşmadı");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("Yayın duyurusu herkese ulaştı ({} ms)", t.elapsed().as_millis());

    let mut gorevler = Vec::new();
    for (i, o) in izleyiciler.iter().enumerate() {
        let mut alici = o.izle(yayinci_id).await?;
        let bitis = Instant::now() + Duration::from_secs(sure);
        gorevler.push(tokio::task::spawn_blocking(move || -> Result<String> {
            let mut cozucu = Cozucu::yeni()?;
            let mut rgb = Vec::new();
            let (mut kare, mut bayt, mut cozulen) = (0u64, 0u64, 0u64);
            let mut gecikmeler = Vec::new();
            let mut ilk: Option<Duration> = None;
            let bas = Instant::now();
            while Instant::now() < bitis {
                let Some(k) = alici.sonraki_bekle() else { break };
                ilk.get_or_insert(bas.elapsed());
                kare += 1;
                bayt += k.veri.len() as u64;
                match cozucu.coz(&k.veri, &mut rgb) {
                    Ok(Some(_)) => {
                        cozulen += 1;
                        gecikmeler.push(simdi_us().saturating_sub(k.zaman_us));
                    }
                    Ok(None) => {}
                    Err(_) => alici.anahtar_iste(),
                }
            }
            gecikmeler.sort_unstable();
            let p = |y: usize| gecikmeler.get(gecikmeler.len() * y / 100).copied().unwrap_or(0) as f64 / 1000.0;
            let sn = bas.elapsed().as_secs_f64();
            Ok(format!(
                "İzleyici{}: ilk kare {} ms, {kare} kare alındı ({:.1} fps), {cozulen} çözüldü, {:.1} Mbit/sn, uçtan uca gecikme ortanca {:.1} ms / %95 {:.1} ms",
                i + 1,
                ilk.unwrap_or_default().as_millis(),
                kare as f64 / sn,
                bayt as f64 * 8.0 / sn / 1e6,
                p(50),
                p(95)
            ))
        }));
    }
    for g in gorevler {
        println!("{}", g.await??);
    }
    let s = yayin.sayaclar();
    println!(
        "Yayıncı: {} kare kodlandı, {} atlandı, kodlama gecikmesi {:.1} ms",
        s.kodlanan,
        s.atlanan,
        s.kodlama_gecikmesi_us as f64 / 1000.0
    );
    tokio::task::block_in_place(|| yayin.durdur());
    verici_yuva.lock().expect("kilit").take();
    for o in izleyiciler {
        o.ayril().await;
    }
    yayinci.ayril().await;
    Ok(())
}
