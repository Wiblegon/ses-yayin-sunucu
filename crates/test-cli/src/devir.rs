//! Faz 4 testleri: host devri, çökme, iki host yarışı, host olamayanların beklemesi.

use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cekirdek::oturum::{KatilmaAyari, OdaOlayi, OdaOturumu};
use cekirdek::sifre_uret;
use tokio::io::{AsyncBufReadExt, BufReader};

pub async fn calistir() -> Result<()> {
    let mut sonuclar = Vec::new();
    for (ad, sonuc) in [
        ("1) Düzgün çıkışta devir", duzgun_cikis().await),
        ("2) Çökmede devir", cokme().await),
        ("3) İki host yarışı", yaris().await),
        ("4) Host olamayanlar bekler", kimse_host_olamaz().await),
    ] {
        match &sonuc {
            Ok(m) => println!("✔ {ad}: {m}\n"),
            Err(e) => println!("✘ {ad}: {e:#}\n"),
        }
        sonuclar.push(sonuc.is_ok());
    }
    if sonuclar.iter().all(|x| *x) {
        println!("== DEVİR TESTLERİ BAŞARILI");
        Ok(())
    } else {
        bail!("devir testlerinden en az biri başarısız")
    }
}

fn oda() -> (String, String) {
    (format!("devir-{}", &sifre_uret()[..8]), sifre_uret())
}

async fn katil(oda: &(String, String), takma: &str, olabilir: bool) -> Result<OdaOturumu> {
    let t = Instant::now();
    let o = OdaOturumu::katil(KatilmaAyari {
        ad: oda.0.clone(),
        sifre: oda.1.clone(),
        takma_ad: takma.into(),
        host_olabilir: olabilir,
        ses_aygitlari: false,
        dosya_alimi: false,
        dosya_klasoru: cekirdek::oturum::varsayilan_dosya_klasoru(),
        kimlik: None,
    })
    .await?;
    println!(
        "   {takma} katıldı ({} ms){}",
        t.elapsed().as_millis(),
        if o.host_mu() { " — HOST" } else { "" }
    );
    Ok(o)
}

/// Koşul sağlanana kadar bekler; geçen süreyi döndürür.
async fn bekle(ne: &str, sure: Duration, mut kosul: impl FnMut() -> bool) -> Result<Duration> {
    let t = Instant::now();
    while !kosul() {
        if t.elapsed() > sure {
            bail!("{} sn içinde olmadı: {ne}", sure.as_secs());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(t.elapsed())
}

fn herkes_bagli(host: &OdaOturumu, uyeler: &[&OdaOturumu]) -> bool {
    host.host_mu()
        && host.uyeler().len() == uyeler.len() + 1
        && uyeler
            .iter()
            .all(|u| u.host_id() == Some(host.ben()) && u.uyeler().len() == uyeler.len() + 1)
}

/// A host; B (olabilir), C (olamaz), D (olabilir) sırayla katılır. A düzgün ayrılır → B host olmalı.
async fn duzgun_cikis() -> Result<String> {
    let o = oda();
    let a = katil(&o, "A", true).await?;
    let b = katil(&o, "B", true).await?;
    let c = katil(&o, "C", false).await?;
    let d = katil(&o, "D", true).await?;
    bekle("4 kişi listede", Duration::from_secs(15), || herkes_bagli(&a, &[&b, &c, &d])).await?;

    let t = Instant::now();
    a.ayril().await;
    bekle("B host oldu, C ve D B'ye bağlandı", Duration::from_secs(20), || herkes_bagli(&b, &[&c, &d])).await?;
    let devir = t.elapsed();

    // Canlı "host olabilir" değişikliği host'a ulaşıyor mu?
    c.host_olabilir_ayarla(true);
    bekle("C'nin host olabilir işareti B'de görünür", Duration::from_secs(5), || {
        b.uyeler().iter().any(|u| u.ad == "C" && u.host_olabilir)
    })
    .await?;

    for x in [b, c, d] {
        x.ayril().await;
    }
    Ok(format!("devir {} ms (C 'host olamaz' olduğu için atlandı, B seçildi)", devir.as_millis()))
}

/// Host ayrı bir süreçte; süreç öldürülür (haber vermeden çökme). B host olmalı, C ona geçmeli.
async fn cokme() -> Result<String> {
    let o = oda();
    let exe = std::env::current_exe()?;
    let mut cocuk = tokio::process::Command::new(exe)
        .args(["host-calistir", "--ad", &o.0, "--sifre", &o.1])
        .env("RUST_LOG", "error,mainline=off")
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("host süreci başlatılamadı")?;
    let mut satirlar = BufReader::new(cocuk.stdout.take().context("stdout")?).lines();
    let satir = tokio::time::timeout(Duration::from_secs(60), satirlar.next_line())
        .await
        .context("host süreci hazır olmadı")??
        .unwrap_or_default();
    if satir != "HAZIR host" {
        bail!("host süreci beklenmeyen çıktı: {satir}");
    }
    println!("   Ayrı süreçte host hazır");

    let b = katil(&o, "B", true).await?;
    let c = katil(&o, "C", true).await?;
    bekle("3 kişi listede", Duration::from_secs(15), || b.uyeler().len() == 3 && c.uyeler().len() == 3).await?;

    let t = Instant::now();
    cocuk.kill().await.context("host süreci öldürülemedi")?;
    println!("   Host süreci öldürüldü");
    bekle("B host oldu, C B'ye bağlandı", Duration::from_secs(30), || herkes_bagli(&b, &[&c])).await?;
    let devir = t.elapsed();

    b.ayril().await;
    c.ayril().await;
    Ok(format!("çökmeden sonra devir {} ms (algılama ~5 sn zaman aşımı dahil)", devir.as_millis()))
}

/// Boş odaya iki kişi aynı anda girer; ikisi de host olabilir. Sonunda tek host kalmalı.
async fn yaris() -> Result<String> {
    let o = oda();
    let (a, b) = tokio::join!(katil(&o, "A", true), katil(&o, "B", true));
    let (a, b) = (a?, b?);
    let ikisi_de_host = a.host_mu() && b.host_mu();
    println!("   Başlangıçta ikisi de host mu: {ikisi_de_host}");

    let sure = bekle("tek host kaldı ve diğeri ona bağlı", Duration::from_secs(45), || {
        herkes_bagli(&a, &[&b]) || herkes_bagli(&b, &[&a])
    })
    .await?;
    let kazanan = if a.host_mu() { "A" } else { "B" };

    a.ayril().await;
    b.ayril().await;
    Ok(if ikisi_de_host {
        format!("iki host çakıştı, {} ms'de çözüldü (host: {kazanan})", sure.as_millis())
    } else {
        format!("çakışma oluşmadı (ikinci giren ilkini DHT'de buldu), host: {kazanan}")
    })
}

/// A host, B 'host olamaz'. A ayrılınca B bekler; host olabilen C gelince B ona bağlanır.
async fn kimse_host_olamaz() -> Result<String> {
    let o = oda();
    let a = katil(&o, "A", true).await?;
    let b = katil(&o, "B", false).await?;
    bekle("2 kişi listede", Duration::from_secs(15), || herkes_bagli(&a, &[&b])).await?;

    let mut olaylar = b.olaylar();
    a.ayril().await;
    let t = Instant::now();
    let araniyor = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(OdaOlayi::HostAraniyor) = olaylar.recv().await {
                return;
            }
        }
    })
    .await
    .is_ok();
    if !araniyor {
        bail!("B 'host aranıyor' durumuna geçmedi");
    }
    println!("   B host bekliyor ({} ms)", t.elapsed().as_millis());

    let c = katil(&o, "C", true).await?;
    let sure = bekle("B, yeni host C'ye bağlandı", Duration::from_secs(30), || herkes_bagli(&c, &[&b])).await?;

    b.ayril().await;
    c.ayril().await;
    Ok(format!("C host olduktan {} ms sonra B bağlandı", sure.as_millis()))
}
