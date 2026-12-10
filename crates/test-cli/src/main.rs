//! Test aracı: odaya sesli katılma, cihaz testi ve tek bilgisayarda uçtan uca ses testi.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cekirdek::oturum::{self, Dagitim, KatilmaAyari, OdaOlayi, OdaOturumu};
use cekirdek::ses::{CERCEVE, SesMotoru, aygit};
use cekirdek::{Bulusma, Dugum, OdaAnahtari, sifre_uret};
use clap::{Parser, Subcommand};
use tokio::io::{AsyncBufReadExt, BufReader};

#[derive(Parser)]
#[command(about = "ses-yayin-sunucu test aracı")]
struct Arg {
    #[command(subcommand)]
    komut: Komut,
}

#[derive(Subcommand)]
enum Komut {
    /// Yeni bir 32 karakterlik oda şifresi üretir.
    Sifre,
    /// Odaya sesli katılır: host varsa ona bağlanır, yoksa host olur.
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
        /// Dosya alımını aç (varsayılan kapalı)
        #[arg(long)]
        dosya_al: bool,
        /// Gelen dosyaların klasörü (varsayılan: İndirilenler\Ses Yayin)
        #[arg(long)]
        klasor: Option<std::path::PathBuf>,
    },
    /// Yankı giderme / gürültü bastırma ölçümü (48 kHz 16 bit mono WAV konuşma kayıtlarıyla).
    SesIslemTest {
        /// Hoparlörden duyulan (uzaktaki) kişinin konuşması
        #[arg(long)]
        uzak: std::path::PathBuf,
        /// Benim konuşmam
        #[arg(long)]
        yakin: std::path::PathBuf,
        /// Çıktı WAV'larının klasörü
        #[arg(long)]
        cikis: std::path::PathBuf,
    },
    /// Faz 6 testi: dosya aktarımı (hız, doğrulama, red, iptal + kaldığı yerden devam).
    DosyaTest {
        /// Test dosyası boyutu (MB)
        #[arg(long, default_value_t = 1024)]
        mb: u64,
    },
    /// Mikrofon ve hoparlörü açıp 5 sn mikrofon seviyesini gösterir.
    Cihazlar,
    /// Tek bilgisayarda N kişilik odayı simüle eder ve ses gecikmesini ölçer.
    SesOzTest {
        /// Kişi sayısı (9 ve üstü host üzerinden dağıtımı dener)
        #[arg(long, default_value_t = 3)]
        kisi: usize,
    },
    /// Faz 1 testi: DHT buluşma + bağlantı + yanlış şifre reddi.
    OzTest,
    /// Faz 4 testi: host devri (düzgün çıkış, çökme), iki host yarışı, host olamayanların beklemesi.
    DevirTest,
    /// Faz 5 ağ testi: bir oturum ekranını paylaşır, diğerleri ağ üzerinden izler.
    YayinTest {
        #[arg(long, default_value = "2K")]
        coz: String,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        #[arg(long, default_value_t = 8)]
        sure: u64,
        #[arg(long, default_value_t = 2)]
        izleyici: usize,
    },
    /// Faz 5 yerel testi: ekranı yakala → kodla → çöz, ölç.
    GoruntuTest {
        /// 480p / 720p / 1080p / 2K / 4K
        #[arg(long, default_value = "2K")]
        coz: String,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        /// Saniye
        #[arg(long, default_value_t = 6)]
        sure: u64,
        /// Son çözülen kareyi bu BMP dosyasına kaydet
        #[arg(long)]
        kayit: Option<String>,
        /// Ekran yerine adında bu geçen pencereyi paylaş
        #[arg(long)]
        pencere: Option<String>,
    },
    /// (Test için) Sessiz host: ses cihazı açmadan odaya katılır ve öldürülene kadar bekler.
    #[command(hide = true)]
    HostCalistir {
        #[arg(long)]
        ad: String,
        #[arg(long)]
        sifre: String,
    },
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
        Komut::Katil { ad, sifre, takma_ad, host_olamam, dosya_al, klasor } => {
            katil(KatilmaAyari {
                ad,
                sifre,
                takma_ad,
                host_olabilir: !host_olamam,
                ses_aygitlari: true,
                dosya_alimi: dosya_al,
                dosya_klasoru: klasor.unwrap_or_else(oturum::varsayilan_dosya_klasoru),
                kimlik: None,
            })
            .await
        }
        Komut::DosyaTest { mb } => dosya_test::calistir(mb).await,
        Komut::SesIslemTest { uzak, yakin, cikis } => ses_islem_test::calistir(&uzak, &yakin, &cikis),
        Komut::Cihazlar => cihazlar().await,
        Komut::SesOzTest { kisi } => ses_oz_test(kisi).await,
        Komut::OzTest => oz_test().await,
        Komut::DevirTest => devir::calistir().await,
        Komut::YayinTest { coz, fps, sure, izleyici } => yayin_test::calistir(&coz, fps, sure, izleyici).await,
        Komut::GoruntuTest { coz, fps, sure, kayit, pencere } => {
            tokio::task::spawn_blocking(move || goruntu_test::calistir(&coz, fps, sure, kayit, pencere)).await?
        }
        Komut::HostCalistir { ad, sifre } => {
            let o = OdaOturumu::katil(KatilmaAyari {
                ad,
                sifre,
                takma_ad: "CokenHost".into(),
                host_olabilir: true,
                ses_aygitlari: false,
                dosya_alimi: false,
                dosya_klasoru: cekirdek::oturum::varsayilan_dosya_klasoru(),
                kimlik: None,
            })
            .await?;
            println!("HAZIR {}", if o.host_mu() { "host" } else { "uye" });
            std::future::pending::<()>().await;
            Ok(())
        }
    }
}

mod devir;
mod dosya_test;
mod ses_islem_test;
mod goruntu_test;
mod yayin_test;

async fn katil(ayar: KatilmaAyari) -> Result<()> {
    println!("Odaya katılınıyor (anahtar türetme + DHT birkaç saniye sürer)...");
    let t = Instant::now();
    let oda = OdaOturumu::katil(ayar).await?;
    // Gerçek mikrofonda yankı giderme + gürültü bastırma açık.
    oda.motor().islem_ayarla(cekirdek::ses::IslemAyari::default());
    println!(
        "{} ({} ms). Mikrofon: {} | Hoparlör: {}",
        if oda.host_mu() { "HOST oldun" } else { "Odaya katıldın" },
        t.elapsed().as_millis(),
        oda.mikrofon_adi.as_deref().unwrap_or("-"),
        oda.hoparlor_adi.as_deref().unwrap_or("-"),
    );
    yardim();

    let mut olaylar = oda.olaylar();
    let mut satirlar = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            o = olaylar.recv() => match o {
                Ok(OdaOlayi::Katildi(ad)) => println!("+ {ad} katıldı"),
                Ok(OdaOlayi::Ayrildi(ad)) => println!("- {ad} ayrıldı"),
                Ok(OdaOlayi::HostDegisti { ad, ben: true }) => println!("★ Artık host sensin (önceki host ayrıldı ya da oda boştu) [{ad}]"),
                Ok(OdaOlayi::HostDegisti { ad, ben: false }) => println!("★ Host: {ad}"),
                Ok(OdaOlayi::HostAraniyor) => println!("… Odada host yok, host olabilen biri bekleniyor"),
                Ok(OdaOlayi::DosyaTeklifi { id, kimden, dosya, boyut }) => println!(
                    "📄 {kimden} dosya göndermek istiyor: {dosya} ({}) → kabul {id} | red {id}",
                    oturum::boyut_yaz(boyut)
                ),
                Ok(OdaOlayi::Bilgi(m)) => println!("· {m}"),
                Err(_) => {}
            },
            satir = satirlar.next_line() => {
                let Some(satir) = satir? else { break };
                if !komut_isle(&oda, satir.trim()) {
                    break;
                }
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    println!("Ayrılınıyor...");
    oda.ayril().await;
    Ok(())
}

fn yardim() {
    println!(
        "Komutlar: liste | ses <ad> <0-500> | mik (mikrofonu aç/kapat) | sagir (sesi aç/kapat) | host (host olabilirim aç/kapat) | dosya (alımı aç/kapat) | gonder <ad> <yol> | kabul/red/iptal <no> | aktarim | cik"
    );
}

fn komut_isle(oda: &OdaOturumu, satir: &str) -> bool {
    let parca: Vec<&str> = satir.split_whitespace().collect();
    match parca.as_slice() {
        [] => {}
        ["liste"] | ["l"] => print!("{}", oturum::ozet(oda)),
        ["ses", ad, yuzde] => match yuzde.parse::<u16>() {
            Ok(y) if y <= 500 => match oda.uyeler().into_iter().find(|u| u.ad.eq_ignore_ascii_case(ad)) {
                Some(u) => {
                    oda.ses_ayarla(&u.id, y);
                    println!("{} sesi %{y}", u.ad);
                }
                None => println!("'{ad}' adında biri yok"),
            },
            _ => println!("ses 0 ile 500 arasında olmalı"),
        },
        ["mik"] => {
            let kapali = !oda.motor().mikrofon_kapali_mi();
            oda.mikrofon_kapat(kapali);
            println!("Mikrofon {}", if kapali { "KAPALI" } else { "açık" });
        }
        ["sagir"] => {
            let s = !oda.motor().sagir_mi();
            oda.sagir_yap(s);
            println!("Ses {}", if s { "KAPALI (sağır)" } else { "açık" });
        }
        ["host"] => {
            let o = !oda.host_olabilir_mi();
            oda.host_olabilir_ayarla(o);
            println!("Host olabilenler listesinde: {}", if o { "EVET" } else { "hayır" });
        }
        ["dosya"] => {
            let a = !oda.dosya_alimi_acik();
            oda.dosya_alimi_ayarla(a);
            println!("Dosya alımı: {} (klasör: {})", if a { "AÇIK" } else { "kapalı" }, oda.dosya_klasoru().display());
        }
        ["gonder", ad, yol @ ..] if !yol.is_empty() => {
            let yol = yol.join(" ");
            match oda.uyeler().into_iter().find(|u| u.ad.eq_ignore_ascii_case(ad) && !u.ben) {
                Some(u) if !u.dosya_alir => println!("{} dosya almayı kapatmış", u.ad),
                Some(u) => match oda.dosya_gonder(u.id, yol.trim_matches('"').into()) {
                    Ok(id) => println!("Gönderiliyor (#{id}), alıcının onayı bekleniyor"),
                    Err(e) => println!("Gönderilemedi: {e:#}"),
                },
                None => println!("'{ad}' adında biri yok"),
            }
        }
        ["kabul", id] | ["red", id] => match id.parse::<u64>() {
            Ok(i) => oda.aktarim_karar(i, parca[0] == "kabul"),
            Err(_) => println!("geçersiz numara"),
        },
        ["iptal", id] => {
            if let Ok(i) = id.parse::<u64>() {
                oda.aktarim_iptal(i);
            }
        }
        ["aktarim"] | ["a"] => {
            for a in oda.aktarimlar() {
                println!(
                    "#{} {} {} {} — {}/{} {:?} ({}/sn)",
                    a.id,
                    if a.yon == cekirdek::dosya::Yon::Gelen { "←" } else { "→" },
                    a.karsi_ad,
                    a.dosya_adi,
                    oturum::boyut_yaz(a.aktarilan),
                    oturum::boyut_yaz(a.boyut),
                    a.durum,
                    oturum::boyut_yaz(a.hiz as u64)
                );
            }
        }
        ["cik"] | ["q"] => return false,
        _ => yardim(),
    }
    true
}

async fn cihazlar() -> Result<()> {
    let id = iroh::SecretKey::generate().public();
    let motor = SesMotoru::yeni(&id)?;
    let a = aygit::baslat(motor.clone())?;
    println!("Mikrofon: {}\nHoparlör: {}", a.mikrofon_adi, a.hoparlor_adi);
    println!("5 sn boyunca konuş, seviye gösterilecek:");
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let s = motor.mikrofon_seviyesi();
        let db = 20.0 * s.max(1e-6).log10();
        let cubuk = "#".repeat(((db + 60.0).max(0.0) / 2.0) as usize);
        println!("{db:>6.1} dBFS |{cubuk}");
    }
    Ok(())
}

/// N kişilik oda: hepsi aynı süreçte, ses cihazı yerine sentetik bip ile.
/// 1. kişi bip çalar, diğerlerinde bip başlangıcının ne kadar gecikmeyle duyulduğu ölçülür.
async fn ses_oz_test(kisi: usize) -> Result<()> {
    if kisi < 2 {
        bail!("en az 2 kişi gerekli");
    }
    let ad = format!("ses-test-{}", &sifre_uret()[..8]);
    let sifre = sifre_uret();
    let ayar = |i: usize| KatilmaAyari {
        ad: ad.clone(),
        sifre: sifre.clone(),
        takma_ad: format!("K{i}"),
        host_olabilir: i == 0,
        ses_aygitlari: false,
        dosya_alimi: false,
        dosya_klasoru: cekirdek::oturum::varsayilan_dosya_klasoru(),
        kimlik: None,
    };

    println!("== {kisi} kişilik oda kuruluyor: {ad}");
    let t = Instant::now();
    let host = OdaOturumu::katil(ayar(0)).await?;
    println!("K0 host oldu ({} ms)", t.elapsed().as_millis());

    let t = Instant::now();
    let mut uyeler = Vec::new();
    let mut bekleyen = Vec::new();
    for i in 1..kisi {
        bekleyen.push(tokio::spawn(OdaOturumu::katil(ayar(i))));
    }
    for b in bekleyen {
        uyeler.push(b.await??);
    }
    println!("{} üye katıldı ({} ms)", kisi - 1, t.elapsed().as_millis());

    // Liste dağılsın ve doğrudan bağlantılar kurulsun.
    let beklenen_dagitim = if kisi <= oturum::DOGRUDAN_SINIR { Dagitim::Dogrudan } else { Dagitim::HostUzerinden };
    let t = Instant::now();
    loop {
        let tamam = uyeler.iter().all(|u| {
            u.uyeler().len() == kisi
                && u.dagitim() == beklenen_dagitim
                && (beklenen_dagitim == Dagitim::HostUzerinden
                    || u.uyeler().iter().filter(|x| !x.ben).all(|x| !x.yol.is_empty()))
        });
        if tamam {
            break;
        }
        if t.elapsed() > Duration::from_secs(30) {
            for u in &uyeler {
                print!("{}", oturum::ozet(u));
            }
            bail!("30 sn içinde herkes birbirine bağlanamadı");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("Herkes hazır ({} ms). Dağıtım: {:?}", t.elapsed().as_millis(), beklenen_dagitim);
    print!("{}", oturum::ozet(&uyeler[0]));

    // Konuşan: K1 (üye). Dinleyenler: host dahil herkes.
    let konusan = uyeler[0].motor().clone();
    let mut dinleyenler: Vec<(String, SesMotoru)> = vec![("K0 (host)".into(), host.motor().clone())];
    for (i, u) in uyeler.iter().enumerate().skip(1) {
        dinleyenler.push((format!("K{}", i + 1), u.motor().clone()));
    }

    // Kazanç testi için: son dinleyende K1'in sesi %300.
    let k1_id = uyeler[0].ben();
    let son = &uyeler[uyeler.len() - 1];
    if uyeler.len() > 1 {
        son.ses_ayarla(&k1_id, 300);
    }

    // 10 ms saat: her tikte konuşana 480 örnek ver, dinleyenlerden 480 örnek çek.
    const BIP_CERCEVE: u64 = 5; // 50 ms bip
    const DONGU: u64 = 40; // her 400 ms'de bir bip
    const TOPLAM_TIK: u64 = 600; // 6 sn
    let mut bip_zamanlari: Vec<u64> = Vec::new();
    let mut duyulma: Vec<Vec<u64>> = vec![Vec::new(); dinleyenler.len()];
    let mut onceki_ses = vec![false; dinleyenler.len()];
    let mut tepe = vec![0f32; dinleyenler.len()];
    let mut cikti = [0f32; CERCEVE];
    let mut aralik = tokio::time::interval(Duration::from_millis(10));
    aralik.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);

    for tik in 0..TOPLAM_TIK {
        aralik.tick().await;
        let dongude = tik % DONGU;
        let mut girdi = [0f32; CERCEVE];
        if dongude < BIP_CERCEVE {
            if dongude == 0 {
                bip_zamanlari.push(tik);
            }
            for (n, s) in girdi.iter_mut().enumerate() {
                let t = (tik * CERCEVE as u64 + n as u64) as f32 / 48_000.0;
                *s = 0.25 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
            }
        }
        konusan.girdi_isle(&girdi);

        for (i, (_, m)) in dinleyenler.iter().enumerate() {
            m.cikti_doldur(&mut cikti);
            let rms = (cikti.iter().map(|x| x * x).sum::<f32>() / CERCEVE as f32).sqrt();
            let ses_var = rms > 0.03;
            if ses_var && !onceki_ses[i] {
                duyulma[i].push(tik);
            }
            onceki_ses[i] = ses_var;
            if tik > 100 {
                tepe[i] = tepe[i].max(rms);
            }
        }
    }

    println!("\n== Sonuçlar (gönderen K1, {} bip). Gecikme = ağ + jitter tamponu (cihaz tamponları hariç)", bip_zamanlari.len());
    let mut basarili = true;
    for (i, (ad, _)) in dinleyenler.iter().enumerate() {
        // Her bip için ondan sonraki ilk duyulmayı eşleştir.
        let mut gecikmeler = Vec::new();
        for &b in &bip_zamanlari {
            if let Some(&d) = duyulma[i].iter().find(|&&d| d >= b && d < b + DONGU) {
                gecikmeler.push((d - b) * 10);
            }
        }
        // İlk bip bağlantı ısınmasıdır; istatistikten çıkar.
        let olcum: Vec<u64> = gecikmeler.iter().skip(1).copied().collect();
        if olcum.is_empty() {
            println!("{ad}: HİÇ DUYULMADI");
            basarili = false;
            continue;
        }
        let ort = olcum.iter().sum::<u64>() as f64 / olcum.len() as f64;
        let maks = olcum.iter().max().copied().unwrap_or(0);
        println!(
            "{ad}: {}/{} bip duyuldu | ortalama {ort:.0} ms, en kötü {maks} ms | tepe seviye {:.2}",
            gecikmeler.len(),
            bip_zamanlari.len(),
            tepe[i]
        );
        if gecikmeler.len() + 1 < bip_zamanlari.len() {
            basarili = false;
        }
    }
    if dinleyenler.len() >= 2 {
        let normal = tepe[0];
        let yuksek = tepe[dinleyenler.len() - 1];
        println!(
            "Kazanç testi: %100 dinleyen tepe {normal:.2}, %300 dinleyen tepe {yuksek:.2} (oran {:.1}x, sınırlayıcı 1.0'da keser)",
            yuksek / normal.max(1e-6)
        );
        if yuksek <= normal * 1.5 {
            println!("! %300 kazanç beklenen etkiyi göstermedi");
            basarili = false;
        }
    }

    for u in uyeler {
        u.ayril().await;
    }
    host.ayril().await;
    if !basarili {
        bail!("ses öz testi BAŞARISIZ");
    }
    println!("\n== SES ÖZ TESTİ BAŞARILI");
    Ok(())
}

/// Faz 1 testi (aynı bilgisayarda): A host olur ve DHT'ye yazar, B okuyup bağlanır, yanlış şifreli C reddedilir.
async fn oz_test() -> Result<()> {
    let ad = format!("oz-test-{}", &sifre_uret()[..8]);
    let sifre = sifre_uret();
    println!("== Oda: {ad}");

    let a = Dugum::baslat(OdaAnahtari::turet(&ad, &sifre)?, "A").await?;
    a.hazir().await;
    let a_bulusma = Bulusma::yeni(a.oda().clone())?;
    let t = Instant::now();
    a_bulusma.host_yaz(a.id()).await?;
    println!("A host kaydını yazdı ({} ms)", t.elapsed().as_millis());

    let a_kabul = {
        let a = a.clone();
        tokio::spawn(async move {
            while let Some(gelen) = a.sonraki_gelen().await {
                let a = a.clone();
                tokio::spawn(async move {
                    match a.gelen_dogrula(gelen).await {
                        Ok(e) => {
                            println!("[A] + {} katıldı", e.karsi_ad);
                            e.baglanti.closed().await;
                        }
                        Err(e) => println!("[A] ! reddedildi: {e:#}"),
                    }
                });
            }
        })
    };

    let b = Dugum::baslat(OdaAnahtari::turet(&ad, &sifre)?, "B").await?;
    b.hazir().await;
    let t = Instant::now();
    let kayit = Bulusma::yeni(b.oda().clone())?
        .host_oku()
        .await?
        .context("B, DHT'de host kaydını bulamadı")?;
    println!("B DHT'den okudu ({} ms)", t.elapsed().as_millis());
    anyhow::ensure!(kayit.host == a.id(), "DHT'deki host A değil");
    let e = b.baglan(kayit.host).await?;
    println!("B, A'ya bağlandı: {}", e.yol_bilgisi());

    let c = Dugum::baslat(OdaAnahtari::turet(&ad, &sifre_uret())?, "C").await?;
    c.hazir().await;
    match c.baglan(a.id()).await {
        Ok(_) => bail!("HATA: yanlış şifreli C kabul edildi!"),
        Err(err) => println!("C beklendiği gibi reddedildi: {err:#}"),
    }

    e.baglanti.close(0u32.into(), b"bitti");
    b.kapat().await;
    c.kapat().await;
    a.kapat().await;
    a_kabul.abort();
    println!("== ÖZ TEST BAŞARILI");
    Ok(())
}
