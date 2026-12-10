//! Faz 1 test aracı: isim + şifre ile odayı bul, host ol ya da host'a bağlan, gecikmeyi ölç.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use cekirdek::{Bulusma, Dugum, OdaAnahtari, bulusma::YENILEME_ARALIGI, sifre_uret};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "ses-yayin-sunucu Faz 1 bağlantı testi")]
struct Arg {
    #[command(subcommand)]
    komut: Komut,
}

#[derive(Subcommand)]
enum Komut {
    /// Yeni bir 32 karakterlik oda şifresi üretir.
    Sifre,
    /// Odaya katılır: host varsa ona bağlanır, yoksa host olur.
    Katil {
        /// Sunucu (oda) adı
        #[arg(long)]
        ad: String,
        /// 32 karakterlik şifre
        #[arg(long)]
        sifre: String,
        /// Odada görünecek adın
        #[arg(long, default_value = "isimsiz")]
        takma_ad: String,
        /// Host olmak istemiyorsan: host yoksa beklersin.
        #[arg(long)]
        host_olamam: bool,
    },
    /// Tek bilgisayarda iki düğümle uçtan uca dener (DHT dahil).
    OzTest,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                // mainline, ulaşılamayan DHT düğümleri için çok gürültülü uyarı basıyor.
                .unwrap_or_else(|_| "warn,mainline=error".into()),
        )
        .init();

    match Arg::parse().komut {
        Komut::Sifre => {
            println!("{}", sifre_uret());
            Ok(())
        }
        Komut::Katil { ad, sifre, takma_ad, host_olamam } => {
            katil(&ad, &sifre, &takma_ad, !host_olamam).await
        }
        Komut::OzTest => oz_test().await,
    }
}

async fn hazirla(ad: &str, sifre: &str, takma_ad: &str) -> Result<(Dugum, Bulusma)> {
    let t = Instant::now();
    let oda = OdaAnahtari::turet(ad, sifre)?;
    println!("Oda anahtarı türetildi ({} ms): {oda:?}", t.elapsed().as_millis());

    let dugum = Dugum::baslat(oda.clone(), takma_ad).await?;
    println!("Düğüm kimliği: {}", dugum.id());
    let t = Instant::now();
    dugum.hazir().await;
    println!("İnternete hazır ({} ms)", t.elapsed().as_millis());

    let bulusma = Bulusma::yeni(oda)?;
    Ok((dugum, bulusma))
}

async fn katil(ad: &str, sifre: &str, takma_ad: &str, host_olabilir: bool) -> Result<()> {
    let (dugum, bulusma) = hazirla(ad, sifre, takma_ad).await?;

    loop {
        let t = Instant::now();
        let kayit = bulusma.host_oku().await?;
        println!("DHT okundu ({} ms): {kayit:?}", t.elapsed().as_millis());

        if let Some(k) = kayit.filter(|k| k.taze_mi() && k.host != dugum.id()) {
            println!("Host bulundu ({} sn önce yazılmış), bağlanılıyor...", k.yas().as_secs());
            match uye_ol(&dugum, k.host).await {
                Ok(()) => return Ok(()),
                Err(e) => println!("Host'a bağlanılamadı: {e:#}"),
            }
        }

        if host_olabilir {
            return host_ol(&dugum, &bulusma).await;
        }
        println!("Odada host yok ve sen host olamıyorsun; 5 sn sonra tekrar bakılacak...");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn uye_ol(dugum: &Dugum, host: iroh::EndpointId) -> Result<()> {
    let t = Instant::now();
    let mut e = dugum.baglan(host).await?;
    println!(
        "Bağlandı ve doğrulandı: host = {} ({} ms)",
        e.karsi_ad,
        t.elapsed().as_millis()
    );

    // İlk saniyelerde bağlantı aktarıcı üzerinden başlar, NAT delinince doğrudan yola geçer.
    for i in 1..=20 {
        let rtt = e.ping().await?;
        println!(
            "ping {i:>2}: {:>6.1} ms | {}",
            rtt.as_secs_f64() * 1000.0,
            e.yol_bilgisi()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    e.baglanti.close(0u32.into(), b"gorusuruz");
    dugum.kapat().await;
    Ok(())
}

async fn host_ol(dugum: &Dugum, bulusma: &Bulusma) -> Result<()> {
    let t = Instant::now();
    bulusma.host_yaz(dugum.id()).await?;
    println!(
        "HOST oldun. Kayıt DHT'ye yazıldı ({} ms). Bağlantı bekleniyor (Ctrl+C ile çık)...",
        t.elapsed().as_millis()
    );

    // Kaydı düzenli yenile ki diğerleri host'un hâlâ burada olduğunu bilsin.
    let yenileyen = {
        let id = dugum.id();
        let bulusma_oda = dugum.oda().clone();
        tokio::spawn(async move {
            let b = match Bulusma::yeni(bulusma_oda) {
                Ok(b) => b,
                Err(e) => return eprintln!("yenileyici başlatılamadı: {e:#}"),
            };
            let mut aralik = tokio::time::interval(YENILEME_ARALIGI);
            aralik.tick().await;
            loop {
                aralik.tick().await;
                if let Err(e) = b.host_yaz(id).await {
                    eprintln!("Host kaydı yenilenemedi: {e:#}");
                }
            }
        })
    };

    loop {
        tokio::select! {
            gelen = dugum.kabul_et() => match gelen {
                None => break,
                Some(Ok(mut e)) => {
                    println!("+ {} katıldı ({})", e.karsi_ad, e.karsi_id().fmt_short());
                    tokio::spawn(async move {
                        let _ = e.yankila().await;
                        println!("- {} ayrıldı", e.karsi_ad);
                    });
                }
                Some(Err(e)) => println!("! Reddedilen bağlantı: {e:#}"),
            },
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    yenileyen.abort();
    dugum.kapat().await;
    Ok(())
}

/// Aynı bilgisayarda: A host olur ve DHT'ye yazar, B DHT'den okuyup A'ya bağlanır.
/// Ayrıca yanlış şifreli C'nin reddedildiğini kontrol eder.
async fn oz_test() -> Result<()> {
    let ad = format!("oz-test-{}", &sifre_uret()[..8]);
    let sifre = sifre_uret();
    println!("== Oda: {ad}");

    println!("\n== A (host) hazırlanıyor");
    let (a, a_bulusma) = hazirla(&ad, &sifre, "A").await?;
    let t = Instant::now();
    a_bulusma.host_yaz(a.id()).await?;
    println!("A host kaydını yazdı ({} ms)", t.elapsed().as_millis());

    let a_kabul = {
        let a = a.clone();
        tokio::spawn(async move {
            while let Some(gelen) = a.kabul_et().await {
                match gelen {
                    Ok(mut e) => {
                        println!("[A] + {} katıldı", e.karsi_ad);
                        tokio::spawn(async move { let _ = e.yankila().await; });
                    }
                    Err(e) => println!("[A] ! reddedildi: {e:#}"),
                }
            }
        })
    };

    println!("\n== B (doğru şifre) hazırlanıyor");
    let (b, b_bulusma) = hazirla(&ad, &sifre, "B").await?;
    let t = Instant::now();
    let kayit = b_bulusma
        .host_oku()
        .await?
        .context("B, DHT'de host kaydını bulamadı")?;
    println!("B DHT'den okudu ({} ms): host = {}", t.elapsed().as_millis(), kayit.host.fmt_short());
    anyhow::ensure!(kayit.host == a.id(), "DHT'deki host A değil");

    let t = Instant::now();
    let mut e = b.baglan(kayit.host).await?;
    println!("B, A'ya bağlandı ({} ms), karşı ad: {}", t.elapsed().as_millis(), e.karsi_ad);
    for i in 1..=5 {
        let rtt = e.ping().await?;
        println!("ping {i}: {:.2} ms | {}", rtt.as_secs_f64() * 1000.0, e.yol_bilgisi());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    println!("\n== C (yanlış şifre) A'ya doğrudan bağlanmayı deniyor");
    let c = Dugum::baslat(OdaAnahtari::turet(&ad, &sifre_uret())?, "C").await?;
    c.hazir().await;
    match c.baglan(a.id()).await {
        Ok(_) => anyhow::bail!("HATA: yanlış şifreli C kabul edildi!"),
        Err(err) => println!("Beklendiği gibi reddedildi: {err:#}"),
    }

    e.baglanti.close(0u32.into(), b"bitti");
    b.kapat().await;
    c.kapat().await;
    a.kapat().await;
    a_kabul.abort();
    println!("\n== ÖZ TEST BAŞARILI");
    Ok(())
}
