//! Dosya paylaşımı: iki kişi arasında doğrudan (P2P), boyut sınırı olmadan.
//!
//! Güvenlik:
//! - Dosya alımı varsayılan olarak KAPALI. Kapalıyken gelen teklifler otomatik reddedilir.
//! - Açıkken bile her dosya için alıcı onay verir; çalıştırılabilir dosyalar uyarıyla gösterilir.
//! - Dosya adı temizlenir (klasör kaçışı, ayrılmış adlar). Dosya asla açılmaz/çalıştırılmaz.
//! - Kaydedilen dosyaya "internetten indirildi" işareti (Zone.Identifier) eklenir: Windows açarken uyarır.
//! - Bütünlük: gönderen dosyanın BLAKE3 özetini önceden yollar, alıcı aldıklarını aynı özetle doğrular.
//!
//! Kaldığı yerden devam: alıcı yarım dosyayı `<klasör>/.yarim/<özet>.part` olarak saklar. Aynı dosya
//! (aynı özet) tekrar gönderilirse sadece eksik kısım istenir.
//!
//! Akış (gönderenin açtığı akışta):
//!   G→A `Dosya(teklif)` · A→G `Kabul{baslangic}` / `Red(neden)` · G→A ham baytlar + bitiş
//!   · A→G `Tamam` / `Hata(neden)`

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Notify, oneshot};

use crate::ag;

const PARCA: usize = 1 << 20;
/// Alıcı bu süre içinde karar vermezse teklif düşer.
const ONAY_SURESI: Duration = Duration::from_secs(10 * 60);
/// Bir kişiden aynı anda en çok bu kadar onay bekleyen teklif.
const AZAMI_BEKLEYEN: usize = 5;

/// "1,5 GB" gibi okunur boyut.
pub fn boyut_yaz(b: u64) -> String {
    const B: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < B.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", B[i]).replace('.', ",") }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DosyaTeklifi {
    pub id: u64,
    pub ad: String,
    pub boyut: u64,
    /// BLAKE3 özeti (onaltılık).
    pub ozet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Yanit {
    Kabul { baslangic: u64 },
    Red(String),
    Tamam,
    Hata(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Yon {
    Gelen,
    Giden,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AktarimDurumu {
    /// Gönderen: dosyanın özeti hesaplanıyor.
    Hazirlaniyor,
    /// Alıcının kararı bekleniyor.
    OnayBekliyor,
    Aktariliyor,
    Dogrulaniyor,
    /// Bitti. Gelen dosyada kaydedildiği yer.
    Tamam(PathBuf),
    Reddedildi(String),
    Hata(String),
    Iptal,
}

impl AktarimDurumu {
    pub fn bitti_mi(&self) -> bool {
        matches!(self, Self::Tamam(_) | Self::Reddedildi(_) | Self::Hata(_) | Self::Iptal)
    }
}

pub struct Aktarim {
    pub id: u64,
    pub yon: Yon,
    pub karsi: EndpointId,
    pub karsi_ad: String,
    pub dosya_adi: String,
    pub boyut: u64,
    pub calistirilabilir: bool,
    aktarilan: AtomicU64,
    /// Bu oturumda aktarıma başlanan yer (devamda > 0). Hız hesabı için.
    baslangic: AtomicU64,
    veri_basladi: Mutex<Option<Instant>>,
    durum: Mutex<AktarimDurumu>,
    iptal: AtomicBool,
    iptal_bildirim: Notify,
    karar: Mutex<Option<oneshot::Sender<bool>>>,
}

/// Arayüz için anlık görünüm.
#[derive(Clone, Debug)]
pub struct AktarimGorunum {
    pub id: u64,
    pub yon: Yon,
    pub karsi_ad: String,
    pub dosya_adi: String,
    pub boyut: u64,
    pub aktarilan: u64,
    pub durum: AktarimDurumu,
    pub calistirilabilir: bool,
    /// Ortalama hız (bayt/sn), veri akarken.
    pub hiz: f64,
    /// Devam edildiyse önceden alınmış kısım.
    pub devam_ofseti: u64,
}

impl Aktarim {
    fn yeni(id: u64, yon: Yon, karsi: EndpointId, karsi_ad: String, dosya_adi: String, boyut: u64) -> Arc<Self> {
        Arc::new(Self {
            id,
            yon,
            karsi,
            karsi_ad,
            calistirilabilir: calistirilabilir_mi(&dosya_adi),
            dosya_adi,
            boyut,
            aktarilan: AtomicU64::new(0),
            baslangic: AtomicU64::new(0),
            veri_basladi: Mutex::new(None),
            durum: Mutex::new(if yon == Yon::Giden { AktarimDurumu::Hazirlaniyor } else { AktarimDurumu::OnayBekliyor }),
            iptal: AtomicBool::new(false),
            iptal_bildirim: Notify::new(),
            karar: Mutex::new(None),
        })
    }

    pub fn durum(&self) -> AktarimDurumu {
        self.durum.lock().expect("kilit").clone()
    }

    fn durum_ayarla(&self, d: AktarimDurumu) {
        *self.durum.lock().expect("kilit") = d;
    }

    pub fn gorunum(&self) -> AktarimGorunum {
        let aktarilan = self.aktarilan.load(Ordering::Relaxed);
        let baslangic = self.baslangic.load(Ordering::Relaxed);
        let hiz = self
            .veri_basladi
            .lock()
            .expect("kilit")
            .map(|t| (aktarilan.saturating_sub(baslangic)) as f64 / t.elapsed().as_secs_f64().max(0.001))
            .unwrap_or(0.0);
        AktarimGorunum {
            id: self.id,
            yon: self.yon,
            karsi_ad: self.karsi_ad.clone(),
            dosya_adi: self.dosya_adi.clone(),
            boyut: self.boyut,
            aktarilan,
            durum: self.durum(),
            calistirilabilir: self.calistirilabilir,
            hiz,
            devam_ofseti: baslangic,
        }
    }

    /// Gelen teklifi kabul et / reddet.
    pub fn karar_ver(&self, kabul: bool) {
        if let Some(t) = self.karar.lock().expect("kilit").take() {
            let _ = t.send(kabul);
        }
    }

    pub fn iptal_et(&self) {
        self.iptal.store(true, Ordering::SeqCst);
        self.iptal_bildirim.notify_waiters();
        self.karar_ver(false);
    }

    fn iptal_mi(&self) -> bool {
        self.iptal.load(Ordering::SeqCst)
    }

    async fn iptal_bekle(&self) {
        loop {
            let n = self.iptal_bildirim.notified();
            if self.iptal_mi() {
                return;
            }
            n.await;
        }
    }

    fn veri_baslat(&self, ofset: u64) {
        self.baslangic.store(ofset, Ordering::Relaxed);
        self.aktarilan.store(ofset, Ordering::Relaxed);
        *self.veri_basladi.lock().expect("kilit") = Some(Instant::now());
    }
}

/// Oturumdaki tüm aktarımlar.
#[derive(Default)]
pub(crate) struct Aktarimlar {
    liste: Mutex<Vec<Arc<Aktarim>>>,
}

impl Aktarimlar {
    fn ekle(&self, a: Arc<Aktarim>) {
        self.liste.lock().expect("kilit").push(a);
    }

    pub(crate) fn bul(&self, id: u64) -> Option<Arc<Aktarim>> {
        self.liste.lock().expect("kilit").iter().find(|a| a.id == id).cloned()
    }

    pub(crate) fn gorunumler(&self) -> Vec<AktarimGorunum> {
        self.liste.lock().expect("kilit").iter().map(|a| a.gorunum()).collect()
    }

    /// Bitmiş aktarımı listeden kaldır.
    pub(crate) fn kaldir(&self, id: u64) {
        self.liste.lock().expect("kilit").retain(|a| a.id != id || !a.durum().bitti_mi());
    }

    pub(crate) fn hepsini_iptal(&self) {
        for a in self.liste.lock().expect("kilit").iter() {
            if !a.durum().bitti_mi() {
                a.iptal_et();
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Gönderen

/// Aktarımı kaydeder ve arka planda gönderir. `akis_ac`: alıcıya yeni bir akış açar.
pub(crate) fn gonder<F>(
    aktarimlar: &Arc<Aktarimlar>,
    karsi: EndpointId,
    karsi_ad: String,
    yol: PathBuf,
    akis_ac: F,
) -> Result<Arc<Aktarim>>
where
    F: std::future::Future<Output = Result<(SendStream, RecvStream)>> + Send + 'static,
{
    let meta = std::fs::metadata(&yol).with_context(|| format!("dosya okunamadı: {}", yol.display()))?;
    if !meta.is_file() {
        bail!("bu bir dosya değil: {}", yol.display());
    }
    let ad = yol.file_name().map(|a| a.to_string_lossy().to_string()).unwrap_or_else(|| "dosya".into());
    let a = Aktarim::yeni(rand::random(), Yon::Giden, karsi, karsi_ad, ad, meta.len());
    aktarimlar.ekle(a.clone());
    let a2 = a.clone();
    tokio::spawn(async move {
        let sonuc = tokio::select! {
            s = gonder_calis(&a2, &yol, akis_ac) => s,
            _ = a2.iptal_bekle() => Err(anyhow::anyhow!("iptal")),
        };
        if let Err(e) = sonuc {
            let d = if a2.iptal_mi() { AktarimDurumu::Iptal } else { AktarimDurumu::Hata(format!("{e:#}")) };
            if !a2.durum().bitti_mi() {
                a2.durum_ayarla(d);
            }
        }
    });
    Ok(a)
}

async fn gonder_calis<F>(a: &Arc<Aktarim>, yol: &Path, akis_ac: F) -> Result<()>
where
    F: std::future::Future<Output = Result<(SendStream, RecvStream)>>,
{
    // Özet: büyük dosyada birkaç saniye sürebilir (çok çekirdekli, bellek eşlemeli).
    let ozet = {
        let yol = yol.to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<String> {
            let mut h = blake3::Hasher::new();
            h.update_mmap_rayon(&yol).context("dosya okunamadı")?;
            Ok(h.finalize().to_hex().to_string())
        })
        .await??
    };
    let (mut gonder, mut al) = akis_ac.await?;
    let teklif = DosyaTeklifi { id: a.id, ad: a.dosya_adi.clone(), boyut: a.boyut, ozet };
    ag::kontrol_yaz(&mut gonder, &crate::oturum::dosya_teklif_mesaji(teklif)).await?;
    a.durum_ayarla(AktarimDurumu::OnayBekliyor);

    let baslangic = match ag::kontrol_oku::<Yanit>(&mut al).await? {
        Some(Yanit::Kabul { baslangic }) if baslangic <= a.boyut => baslangic,
        Some(Yanit::Red(neden)) => {
            a.durum_ayarla(AktarimDurumu::Reddedildi(neden));
            return Ok(());
        }
        Some(_) => bail!("beklenmeyen yanıt"),
        None => bail!("alıcı yanıt vermeden bağlantıyı kapattı"),
    };

    a.durum_ayarla(AktarimDurumu::Aktariliyor);
    a.veri_baslat(baslangic);
    let mut dosya = tokio::fs::File::open(yol).await.context("dosya açılamadı")?;
    dosya.seek(std::io::SeekFrom::Start(baslangic)).await?;
    let mut kalan = a.boyut - baslangic;
    let mut tampon = vec![0u8; PARCA];
    while kalan > 0 {
        let n = (kalan as usize).min(PARCA);
        dosya.read_exact(&mut tampon[..n]).await.context("dosya okunurken hata (değişti mi?)")?;
        gonder.write_all(&tampon[..n]).await.context("bağlantı kesildi")?;
        kalan -= n as u64;
        a.aktarilan.fetch_add(n as u64, Ordering::Relaxed);
        if a.iptal_mi() {
            let _ = gonder.reset(1u32.into());
            bail!("iptal");
        }
    }
    gonder.finish().ok();
    a.durum_ayarla(AktarimDurumu::Dogrulaniyor);
    match ag::kontrol_oku::<Yanit>(&mut al).await? {
        Some(Yanit::Tamam) => a.durum_ayarla(AktarimDurumu::Tamam(yol.to_path_buf())),
        Some(Yanit::Hata(m)) => a.durum_ayarla(AktarimDurumu::Hata(format!("alıcı: {m}"))),
        _ => bail!("alıcı doğrulama sonucunu bildirmedi"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Alıcı

pub(crate) struct AlimAyari {
    pub acik: bool,
    pub klasor: PathBuf,
}

/// Gelen teklif. Dönen aktarım (varsa) alıcının kararını bekler.
pub(crate) async fn al(
    aktarimlar: Arc<Aktarimlar>,
    karsi: EndpointId,
    karsi_ad: String,
    teklif: DosyaTeklifi,
    ayar: AlimAyari,
    mut gonder: SendStream,
    al: RecvStream,
    teklif_geldi: impl FnOnce(&Arc<Aktarim>),
) {
    if !ayar.acik {
        let _ = ag::kontrol_yaz(&mut gonder, &Yanit::Red("dosya alımı kapalı".into())).await;
        let _ = gonder.finish();
        return;
    }
    let ozet = match blake3::Hash::from_hex(&teklif.ozet) {
        Ok(o) => o,
        Err(_) => {
            let _ = ag::kontrol_yaz(&mut gonder, &Yanit::Red("geçersiz teklif".into())).await;
            return;
        }
    };
    // Aynı kişiden çok sayıda bekleyen teklif (taciz) → reddet.
    let bekleyen = aktarimlar
        .liste
        .lock()
        .expect("kilit")
        .iter()
        .filter(|a| a.yon == Yon::Gelen && a.karsi == karsi && a.durum() == AktarimDurumu::OnayBekliyor)
        .count();
    if bekleyen >= AZAMI_BEKLEYEN {
        let _ = ag::kontrol_yaz(&mut gonder, &Yanit::Red("alıcının bekleyen çok teklifi var".into())).await;
        let _ = gonder.finish();
        return;
    }
    let ad = ad_temizle(&teklif.ad);
    // Kimliği gönderenin seçtiği değil, kendimiz üretiriz (çakışma olmasın).
    let a = Aktarim::yeni(rand::random(), Yon::Gelen, karsi, karsi_ad, ad, teklif.boyut);
    let (tx, rx) = oneshot::channel();
    *a.karar.lock().expect("kilit") = Some(tx);
    aktarimlar.ekle(a.clone());
    teklif_geldi(&a);

    let sonuc = alim_calis(&a, ozet, &ayar.klasor, gonder, al, rx).await;
    if let Err(e) = sonuc {
        let d = if a.iptal_mi() { AktarimDurumu::Iptal } else { AktarimDurumu::Hata(format!("{e:#}")) };
        if !a.durum().bitti_mi() {
            a.durum_ayarla(d);
        }
    }
}

async fn alim_calis(
    a: &Arc<Aktarim>,
    ozet: blake3::Hash,
    klasor: &Path,
    mut gonder: SendStream,
    mut al: RecvStream,
    karar: oneshot::Receiver<bool>,
) -> Result<()> {
    let (kabul, neden) = tokio::select! {
        k = karar => (k.unwrap_or(false), "reddettin"),
        _ = tokio::time::sleep(ONAY_SURESI) => (false, "zaman aşımı"),
        // Gönderen vazgeçip akışı kapatırsa beklemeyi bırak.
        _ = al.received_reset() => {
            a.durum_ayarla(AktarimDurumu::Iptal);
            return Ok(());
        }
    };
    if !kabul {
        let _ = ag::kontrol_yaz(&mut gonder, &Yanit::Red("alıcı reddetti".into())).await;
        let _ = gonder.finish();
        a.durum_ayarla(AktarimDurumu::Reddedildi(neden.into()));
        return Ok(());
    }

    // Yarım kalmış aynı dosya varsa kaldığı yerden devam.
    let yarim_klasor = klasor.join(".yarim");
    tokio::fs::create_dir_all(&yarim_klasor).await.context("indirme klasörü oluşturulamadı")?;
    gizle(&yarim_klasor);
    let parca_yolu = yarim_klasor.join(format!("{}.part", ozet.to_hex()));
    let mevcut = tokio::fs::metadata(&parca_yolu).await.map(|m| m.len()).unwrap_or(0);
    let mevcut = if mevcut > a.boyut { 0 } else { mevcut };
    let (mut ozetleyici, mevcut) = {
        let yol = parca_yolu.clone();
        tokio::task::spawn_blocking(move || -> Result<(blake3::Hasher, u64)> {
            let mut h = blake3::Hasher::new();
            if mevcut == 0 {
                return Ok((h, 0));
            }
            let mut f = std::fs::File::open(&yol)?;
            let mut t = vec![0u8; PARCA];
            let mut okunan = 0u64;
            while okunan < mevcut {
                let n = f.read(&mut t[..((mevcut - okunan) as usize).min(PARCA)])?;
                if n == 0 {
                    break;
                }
                h.update(&t[..n]);
                okunan += n as u64;
            }
            Ok((h, okunan))
        })
        .await??
    };
    let dosya = tokio::fs::OpenOptions::new().create(true).write(true).open(&parca_yolu).await?;
    dosya.set_len(mevcut).await?;
    let mut dosya = tokio::io::BufWriter::with_capacity(4 << 20, dosya);
    dosya.seek(std::io::SeekFrom::Start(mevcut)).await?;

    ag::kontrol_yaz(&mut gonder, &Yanit::Kabul { baslangic: mevcut }).await?;
    a.durum_ayarla(AktarimDurumu::Aktariliyor);
    a.veri_baslat(mevcut);

    let mut alinan = mevcut;
    let mut tampon = vec![0u8; PARCA];
    loop {
        if a.iptal_mi() {
            let _ = al.stop(1u32.into());
            dosya.flush().await.ok();
            bail!("iptal");
        }
        let n = match al.read(&mut tampon).await {
            Ok(Some(n)) => n,
            Ok(None) => break,
            Err(e) => {
                dosya.flush().await.ok();
                bail!("bağlantı kesildi ({e}); aynı dosya tekrar gönderilirse kaldığı yerden devam eder");
            }
        };
        if alinan + n as u64 > a.boyut {
            bail!("gönderen bildirdiğinden fazla veri yolladı");
        }
        dosya.write_all(&tampon[..n]).await.context("diske yazılamadı (yer kalmadı mı?)")?;
        ozetleyici.update(&tampon[..n]);
        alinan += n as u64;
        a.aktarilan.store(alinan, Ordering::Relaxed);
    }
    dosya.flush().await?;
    drop(dosya);
    if alinan != a.boyut {
        bail!(
            "gönderen yarıda durdurdu ({} / {}); tekrar gönderirse kaldığı yerden devam eder",
            boyut_yaz(alinan),
            boyut_yaz(a.boyut)
        );
    }

    a.durum_ayarla(AktarimDurumu::Dogrulaniyor);
    if ozetleyici.finalize() != ozet {
        let _ = tokio::fs::remove_file(&parca_yolu).await;
        let _ = ag::kontrol_yaz(&mut gonder, &Yanit::Hata("doğrulama başarısız (dosya bozuk geldi)".into())).await;
        bail!("doğrulama başarısız: dosya bozuk geldi, silindi");
    }
    let hedef = benzersiz_yol(klasor, &a.dosya_adi);
    tokio::fs::rename(&parca_yolu, &hedef).await.context("dosya yerine taşınamadı")?;
    internetten_isaretle(&hedef);
    let _ = ag::kontrol_yaz(&mut gonder, &Yanit::Tamam).await;
    let _ = gonder.finish();
    a.durum_ayarla(AktarimDurumu::Tamam(hedef));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Yardımcılar

const CALISTIRILABILIR: &[&str] = &[
    "exe", "msi", "msix", "appx", "bat", "cmd", "com", "scr", "pif", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf",
    "wsh", "hta", "jar", "lnk", "reg", "cpl", "msc", "dll", "sys", "inf", "url", "iso", "img", "vhd", "vhdx",
];

pub fn calistirilabilir_mi(ad: &str) -> bool {
    Path::new(ad)
        .extension()
        .map(|u| u.to_string_lossy().to_lowercase())
        .is_some_and(|u| CALISTIRILABILIR.contains(&u.as_str()))
}

/// Gelen dosya adını güvenli hale getirir: klasör parçaları, yasak karakterler, ayrılmış adlar.
pub fn ad_temizle(ad: &str) -> String {
    let son = ad.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = son
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).trim_start_matches('.').to_string();
    let govde = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    const AYRILMIS: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
        "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if AYRILMIS.contains(&govde.as_str()) {
        s.insert(0, '_');
    }
    if s.is_empty() {
        s = "dosya".into();
    }
    if s.chars().count() > 200 {
        let uzanti = Path::new(&s).extension().map(|u| format!(".{}", u.to_string_lossy())).unwrap_or_default();
        let kisa: String = s.chars().take(200 - uzanti.chars().count().min(20)).collect();
        s = format!("{kisa}{}", if uzanti.chars().count() <= 20 { uzanti } else { String::new() });
    }
    s
}

fn benzersiz_yol(klasor: &Path, ad: &str) -> PathBuf {
    let ilk = klasor.join(ad);
    if !ilk.exists() {
        return ilk;
    }
    let p = Path::new(ad);
    let govde = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| ad.into());
    let uzanti = p.extension().map(|u| format!(".{}", u.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|i| klasor.join(format!("{govde} ({i}){uzanti}")))
        .find(|y| !y.exists())
        .expect("sonsuz")
}

/// Windows "Mark of the Web": dosya açılırken SmartScreen/Office uyarı verir.
fn internetten_isaretle(yol: &Path) {
    #[cfg(windows)]
    {
        let mut ads = yol.as_os_str().to_owned();
        ads.push(":Zone.Identifier");
        let _ = std::fs::write(ads, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(windows))]
    let _ = yol;
}

fn gizle(yol: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("attrib").arg("+h").arg(yol).output();
    }
    #[cfg(not(windows))]
    let _ = yol;
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn ad_temizleme() {
        assert_eq!(ad_temizle("..\\..\\Windows\\system32\\kotu.dll"), "kotu.dll");
        assert_eq!(ad_temizle("../../etc/passwd"), "passwd");
        assert_eq!(ad_temizle("CON.txt"), "_CON.txt");
        assert_eq!(ad_temizle("a<b>c:d?.txt"), "a_b_c_d_.txt");
        assert_eq!(ad_temizle("gizli. . "), "gizli");
        assert_eq!(ad_temizle(""), "dosya");
        assert_eq!(ad_temizle(".."), "dosya");
        assert_eq!(ad_temizle("Tatil fotoğrafı.jpg"), "Tatil fotoğrafı.jpg");
    }

    #[test]
    fn calistirilabilir_tespiti() {
        assert!(calistirilabilir_mi("kurulum.EXE"));
        assert!(calistirilabilir_mi("x.ps1"));
        assert!(!calistirilabilir_mi("film.mkv"));
        assert!(!calistirilabilir_mi("benioku"));
    }
}
