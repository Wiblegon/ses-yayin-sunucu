//! Oda oturumu: odaya katılma, host olma, host devri, üye listesi, üyeler arası doğrudan bağlantı ve ses.
//!
//! Dağıtım (karma model):
//! - Odada ≤ 8 kişi: herkes sesini herkese doğrudan gönderir (en düşük gecikme).
//! - Daha kalabalık: herkes sesini host'a gönderir, host diğerlerine iletir (karıştırmadan).
//!
//! Host devri:
//! - Host düzgün ayrılırsa halefini herkese bildirir, herkes ona geçer.
//! - Host çökerse (~5 sn sessizlik) herkes aynı listeden aynı halefi seçer: katılma sırasına göre
//!   "host olabilir" işaretli ilk kişi. Halef host olur, diğerleri ona bağlanır.
//! - İki kişi aynı anda host olursa (yarış), DHT kaydını gören taraflardan kimliği büyük olan
//!   küçük olana teslim olur; kendi üyelerini de oraya yönlendirir.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::ag::{self, Dugum};
use crate::bulusma::{Bulusma, YENILEME_ARALIGI};
use crate::oda::OdaAnahtari;
use crate::ses::aygit::{self, SesAygitlari};
use crate::ses::{KisaId, SesMotoru, kisa_id};
pub use crate::dosya::boyut_yaz;
use crate::dosya::{self, AktarimGorunum, Aktarimlar, AlimAyari, DosyaTeklifi};
use crate::yayin::{YayinAlici, YayinOzeti, YayinVerici, Yayinci};
use std::path::PathBuf;

/// Bu sayıya kadar (dahil) herkes herkese doğrudan gönderir.
pub const DOGRUDAN_SINIR: usize = 8;
const PING_ARALIGI: Duration = Duration::from_secs(2);
/// Bağlanan taraf ilk mesajını bu sürede göndermeli.
const ILK_MESAJ_SURESI: Duration = Duration::from_secs(10);
/// Halef, host olduğunu üstlenene kadar gelen "host arıyorum" bağlantılarını bu kadar bekletir.
const HALEF_BEKLEME: Duration = Duration::from_secs(10);
/// Odada host yokken (ve ben host olamıyorsam) DHT'ye bakma aralığı.
const HOST_ARAMA_ARALIGI: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dagitim {
    Dogrudan,
    HostUzerinden,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UyeOzet {
    pub id: EndpointId,
    pub ad: String,
    pub host: bool,
    pub host_olabilir: bool,
    /// Ekran paylaşıyorsa yayın bilgisi.
    #[serde(default)]
    pub yayin: Option<YayinOzeti>,
    /// Dosya almaya açık mı (varsayılan kapalı).
    #[serde(default)]
    pub dosya_alir: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Kontrol {
    /// Yeni akışta ilk mesaj: dosya göndermek istiyorum.
    Dosya(DosyaTeklifi),
    /// Üye → host: dosya alımını açtım/kapattım.
    DosyaAlir(bool),
    /// Yeni akışta ilk mesaj: "senin yayınını izlemek istiyorum".
    Izle,
    /// Üye → host: ekran paylaşımına başladım / bitirdim.
    Yayin(Option<YayinOzeti>),
    /// Bağlanan → karşı taraf, ilk mesaj: "seni host olarak arıyorum".
    Merhaba { host_olabilir: bool },
    /// Bağlanan → karşı taraf, ilk mesaj: "üyeler arası doğrudan ses bağlantısı".
    Es,
    /// Host → üyeler: güncel liste.
    Durum { uyeler: Vec<UyeOzet>, dagitim: Dagitim },
    /// Üye → host: "host olabilenler" listesinde olup olmadığım değişti.
    HostOlabilir(bool),
    /// Host → üyeler: artık host bu kişi (None: kimse yok, kendiniz bakın).
    HostDegisti(Option<EndpointId>),
    Ping(u64),
    Pong(u64),
}

#[derive(Clone, Debug)]
pub enum OdaOlayi {
    Katildi(String),
    Ayrildi(String),
    /// Yeni host (adı); `ben` = host artık benim.
    HostDegisti { ad: String, ben: bool },
    /// Host yok ve ben host olamıyorum: bekleniyor.
    HostAraniyor,
    /// Biri dosya göndermek istiyor (onay bekliyor).
    DosyaTeklifi { id: u64, kimden: String, dosya: String, boyut: u64 },
    Bilgi(String),
}

/// `dosya` modülünün akışa yazdığı ilk mesaj.
pub(crate) fn dosya_teklif_mesaji(t: DosyaTeklifi) -> Kontrol {
    Kontrol::Dosya(t)
}

/// Arayüzde gösterilecek bir üye.
#[derive(Clone, Debug)]
pub struct UyeGorunum {
    pub id: EndpointId,
    pub ad: String,
    pub host: bool,
    pub host_olabilir: bool,
    pub ben: bool,
    pub konusuyor: bool,
    pub yayin: Option<YayinOzeti>,
    pub dosya_alir: bool,
    /// Sesi: 0-500 (%).
    pub ses_yuzde: u16,
    /// Bu kişiye bağlantı yolu ("doğrudan P2P, RTT 12 ms" gibi). Kendim için boş.
    pub yol: String,
}

pub struct KatilmaAyari {
    pub ad: String,
    pub sifre: String,
    pub takma_ad: String,
    /// "Host olabilenler" listesinde miyim? (Odaya girdikten sonra da değiştirilebilir.)
    pub host_olabilir: bool,
    /// Mikrofon/hoparlör açılsın mı (testlerde kapalı).
    pub ses_aygitlari: bool,
    /// Dosya alımı (güvenlik için varsayılan kapalı).
    pub dosya_alimi: bool,
    /// Gelen dosyaların kaydedileceği klasör.
    pub dosya_klasoru: PathBuf,
    /// Kalıcı kimlik (gizli anahtar). `None`: her açılışta yeni kimlik.
    pub kimlik: Option<[u8; 32]>,
}

/// Varsayılan indirme klasörü: `<kullanıcı>\Downloads\Ses Yayin`.
pub fn varsayilan_dosya_klasoru() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Downloads")
        .join("Ses Yayin")
}

struct Baglanti {
    conn: Connection,
    ad: String,
    /// Host tarafında: bu üyeye kontrol mesajı göndermek için. `None` = üyeler arası doğrudan bağlantı.
    kontrol: Option<mpsc::UnboundedSender<Kontrol>>,
    host_olabilir: bool,
    yayin: Option<YayinOzeti>,
    dosya_alir: bool,
}

struct Durum {
    host_id: Option<EndpointId>,
    /// Her rol değişiminde artar; eski görevler yeni duruma karışmasın.
    nesil: u64,
    uyeler: Vec<UyeOzet>,
    /// Host tarafında: üyelerin katılma sırası (halef seçimi bu sıraya göre).
    sira: Vec<EndpointId>,
    dagitim: Dagitim,
    baglantilar: HashMap<EndpointId, Baglanti>,
    host_rtt: Option<Duration>,
    ben_host_olabilir: bool,
    /// Üye tarafında: host'a mesaj göndermek için.
    host_kontrol: Option<mpsc::UnboundedSender<Kontrol>>,
    ben_yayin: Option<YayinOzeti>,
    ben_dosya_alir: bool,
}

struct Ic {
    dugum: Dugum,
    motor: SesMotoru,
    bulusma: Bulusma,
    takma_ad: String,
    durum: Mutex<Durum>,
    olay: broadcast::Sender<OdaOlayi>,
    gorevler: Mutex<Vec<JoinHandle<()>>>,
    /// Sadece host iken çalışan görevler (DHT yenileme, çakışma denetimi).
    host_gorevleri: Mutex<Vec<JoinHandle<()>>>,
    ayriliyor: AtomicBool,
    yayinci: Mutex<Option<Arc<Yayinci>>>,
    aktarimlar: Arc<Aktarimlar>,
    dosya_klasoru: Mutex<PathBuf>,
}

pub struct OdaOturumu {
    ic: Arc<Ic>,
    _aygitlar: Option<SesAygitlari>,
    pub mikrofon_adi: Option<String>,
    pub hoparlor_adi: Option<String>,
}

impl OdaOturumu {
    /// Odaya katılır: canlı host varsa ona bağlanır, yoksa (izin varsa) host olur.
    /// Host yoksa ve host olamıyorsam, biri host olana kadar bekler.
    pub async fn katil(ayar: KatilmaAyari) -> Result<Self> {
        let oda = OdaAnahtari::turet(&ayar.ad, &ayar.sifre)?;
        let kimlik = ayar.kimlik.map(|b| iroh::SecretKey::from_bytes(&b));
        let dugum = Dugum::baslat_kimlikle(oda.clone(), &ayar.takma_ad, kimlik).await?;
        dugum.hazir().await;
        let motor = SesMotoru::yeni(&dugum.id())?;
        let (olay, _) = broadcast::channel(256);

        let ic = Arc::new(Ic {
            motor: motor.clone(),
            bulusma: Bulusma::yeni(oda)?,
            takma_ad: ayar.takma_ad.trim().to_string(),
            durum: Mutex::new(Durum {
                host_id: None,
                nesil: 0,
                uyeler: Vec::new(),
                sira: Vec::new(),
                dagitim: Dagitim::Dogrudan,
                baglantilar: HashMap::new(),
                host_rtt: None,
                ben_host_olabilir: ayar.host_olabilir,
                host_kontrol: None,
                ben_yayin: None,
                ben_dosya_alir: ayar.dosya_alimi,
            }),
            dugum,
            olay,
            gorevler: Mutex::new(Vec::new()),
            host_gorevleri: Mutex::new(Vec::new()),
            ayriliyor: AtomicBool::new(false),
            yayinci: Mutex::new(None),
            aktarimlar: Arc::new(Aktarimlar::default()),
            dosya_klasoru: Mutex::new(ayar.dosya_klasoru),
        });

        ic.gorev(kabul_dongusu(ic.clone()));
        genel_arama(ic.clone(), Vec::new()).await?;

        let (aygitlar, mik, hop) = if ayar.ses_aygitlari {
            let a = aygit::baslat(motor)?;
            let (m, h) = (a.mikrofon_adi.clone(), a.hoparlor_adi.clone());
            (Some(a), Some(m), Some(h))
        } else {
            (None, None, None)
        };

        Ok(Self { ic, _aygitlar: aygitlar, mikrofon_adi: mik, hoparlor_adi: hop })
    }

    pub fn ben(&self) -> EndpointId {
        self.ic.dugum.id()
    }

    pub fn host_mu(&self) -> bool {
        self.ic.ben_host()
    }

    pub fn host_id(&self) -> Option<EndpointId> {
        self.ic.durum.lock().expect("kilit").host_id
    }

    pub fn olaylar(&self) -> broadcast::Receiver<OdaOlayi> {
        self.ic.olay.subscribe()
    }

    pub fn motor(&self) -> &SesMotoru {
        &self.ic.motor
    }

    pub fn dagitim(&self) -> Dagitim {
        self.ic.durum.lock().expect("kilit").dagitim
    }

    pub fn host_rtt(&self) -> Option<Duration> {
        self.ic.durum.lock().expect("kilit").host_rtt
    }

    pub fn host_olabilir_mi(&self) -> bool {
        self.ic.durum.lock().expect("kilit").ben_host_olabilir
    }

    /// "Host olabilenler" listesine kendimi ekler/çıkarırım.
    pub fn host_olabilir_ayarla(&self, olabilir: bool) {
        let ic = &self.ic;
        let host_kontrol = {
            let mut d = ic.durum.lock().expect("kilit");
            d.ben_host_olabilir = olabilir;
            d.host_kontrol.clone()
        };
        if ic.ben_host() {
            ic.durum_yayinla();
        } else if let Some(k) = host_kontrol {
            let _ = k.send(Kontrol::HostOlabilir(olabilir));
        }
    }

    pub fn uyeler(&self) -> Vec<UyeGorunum> {
        let konusanlar: HashMap<KisaId, bool> = self
            .ic
            .motor
            .kaynak_durumlari()
            .into_iter()
            .map(|k| (k.kaynak, k.konusuyor))
            .collect();
        let ben = self.ic.dugum.id();
        let d = self.ic.durum.lock().expect("kilit");
        d.uyeler
            .iter()
            .map(|u| {
                let k = kisa_id(&u.id);
                UyeGorunum {
                    id: u.id,
                    ad: u.ad.clone(),
                    host: u.host,
                    host_olabilir: if u.id == ben { d.ben_host_olabilir } else { u.host_olabilir },
                    ben: u.id == ben,
                    yayin: if u.id == ben { d.ben_yayin } else { u.yayin },
                    dosya_alir: if u.id == ben { d.ben_dosya_alir } else { u.dosya_alir },
                    konusuyor: if u.id == ben {
                        !self.ic.motor.mikrofon_kapali_mi() && self.ic.motor.mikrofon_seviyesi() > 0.003
                    } else {
                        konusanlar.get(&k).copied().unwrap_or(false)
                    },
                    ses_yuzde: (self.ic.motor.kazanc(&k) * 100.0).round() as u16,
                    yol: d
                        .baglantilar
                        .get(&u.id)
                        .map(|b| ag::yol_bilgisi(&b.conn))
                        .unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Bir kişinin sesini ayarlar (%0 - %500).
    pub fn ses_ayarla(&self, id: &EndpointId, yuzde: u16) {
        self.ic.motor.kazanc_ayarla(kisa_id(id), yuzde.min(500) as f32 / 100.0);
    }

    pub fn mikrofon_kapat(&self, kapali: bool) {
        self.ic.motor.mikrofon_kapat(kapali);
    }

    pub fn sagir_yap(&self, sagir: bool) {
        self.ic.motor.sagir_yap(sagir);
    }

    /// Ekran paylaşımını odaya duyurur. Dönen uca kodlanmış kareler verilir; bırakılınca yayın biter.
    pub fn yayin_baslat(&self, ozet: YayinOzeti) -> YayinVerici {
        let yayinci = Yayinci::yeni(ozet);
        if let Some(eski) = self.ic.yayinci.lock().expect("kilit").replace(yayinci.clone()) {
            eski.kapat();
        }
        self.ic.yayin_duyur(Some(ozet));
        let ic = Arc::downgrade(&self.ic);
        let bu = Arc::downgrade(&yayinci);
        YayinVerici {
            yayinci,
            bitir: Some(Box::new(move || {
                let Some(ic) = ic.upgrade() else { return };
                let mut y = ic.yayinci.lock().expect("kilit");
                // Bu yayın hâlâ geçerliyse kapat (arada yenisi başladıysa dokunma).
                if y.as_ref().is_some_and(|y| bu.upgrade().is_some_and(|b| Arc::ptr_eq(y, &b))) {
                    if let Some(y) = y.take() {
                        y.kapat();
                    }
                    drop(y);
                    ic.yayin_duyur(None);
                }
            })),
        }
    }

    /// Bir üyenin yayınını izlemeye başlar. Bağlantı yoksa doğrudan bağlanır.
    /// (Dönen iş oturuma referans tutmaz; oturum kilidi bırakıldıktan sonra beklenebilir.)
    pub fn izle(&self, yayinci: EndpointId) -> impl std::future::Future<Output = Result<YayinAlici>> + Send + 'static {
        izle_ic(self.ic.clone(), yayinci)
    }
}

async fn izle_ic(ic: Arc<Ic>, yayinci: EndpointId) -> Result<YayinAlici> {
    if yayinci == ic.dugum.id() {
        bail!("kendi yayınını izleyemezsin");
    }
    let conn = baglanti_al(&ic, yayinci).await.context("yayıncıya bağlanılamadı")?;
    let (mut gonder, al) = conn.open_bi().await.context("izleme akışı açılamadı")?;
    ag::kontrol_yaz(&mut gonder, &Kontrol::Izle).await?;
    Ok(YayinAlici::baslat(yayinci, gonder, al))
}

/// Bir üyeyle mevcut bağlantıyı döndürür; yoksa doğrudan bağlantı kurar.
async fn baglanti_al(ic: &Arc<Ic>, kim: EndpointId) -> Result<Connection> {
    let conn = ic.durum.lock().expect("kilit").baglantilar.get(&kim).map(|b| b.conn.clone());
    if let Some(c) = conn {
        return Ok(c);
    }
    let e = ic.dugum.baglan(kim).await?;
    let (conn, ad, mut gonder, al) = e.parcala();
    ag::kontrol_yaz(&mut gonder, &Kontrol::Es).await?;
    dogrudan_es(ic.clone(), conn.clone(), ad, gonder, al);
    Ok(conn)
}

impl OdaOturumu {
    pub fn dosya_alimi_acik(&self) -> bool {
        self.ic.durum.lock().expect("kilit").ben_dosya_alir
    }

    /// Dosya alımını açar/kapatır ve odaya duyurur (kapalıyken gelen teklifler otomatik reddedilir).
    pub fn dosya_alimi_ayarla(&self, acik: bool) {
        let ic = &self.ic;
        let host_kontrol = {
            let mut d = ic.durum.lock().expect("kilit");
            d.ben_dosya_alir = acik;
            d.host_kontrol.clone()
        };
        if ic.ben_host() {
            ic.durum_yayinla();
        } else if let Some(k) = host_kontrol {
            let _ = k.send(Kontrol::DosyaAlir(acik));
        }
    }

    pub fn dosya_klasoru(&self) -> PathBuf {
        self.ic.dosya_klasoru.lock().expect("kilit").clone()
    }

    /// Bundan sonra gelen dosyalar bu klasöre kaydedilir.
    pub fn dosya_klasoru_ayarla(&self, klasor: PathBuf) {
        *self.ic.dosya_klasoru.lock().expect("kilit") = klasor;
    }

    /// Bir üyeye dosya gönderir (arka planda). Aktarımın kimliğini döndürür.
    pub fn dosya_gonder(&self, kime: EndpointId, yol: PathBuf) -> Result<u64> {
        let ic = self.ic.clone();
        if kime == ic.dugum.id() {
            bail!("kendine dosya gönderemezsin");
        }
        let ad = ic.ad_bul(&kime);
        let ic2 = ic.clone();
        let akis = async move {
            let conn = baglanti_al(&ic2, kime).await.context("alıcıya bağlanılamadı")?;
            conn.open_bi().await.context("aktarım akışı açılamadı")
        };
        let a = dosya::gonder(&ic.aktarimlar, kime, ad, yol, akis)?;
        Ok(a.id)
    }

    pub fn aktarimlar(&self) -> Vec<AktarimGorunum> {
        self.ic.aktarimlar.gorunumler()
    }

    /// Gelen dosya teklifine karar ver.
    pub fn aktarim_karar(&self, id: u64, kabul: bool) {
        if let Some(a) = self.ic.aktarimlar.bul(id) {
            a.karar_ver(kabul);
        }
    }

    pub fn aktarim_iptal(&self, id: u64) {
        if let Some(a) = self.ic.aktarimlar.bul(id) {
            a.iptal_et();
        }
    }

    /// Bitmiş bir aktarımı listeden kaldırır.
    pub fn aktarim_kaldir(&self, id: u64) {
        self.ic.aktarimlar.kaldir(id);
    }
}

impl OdaOturumu {
    /// Odadan düzgünce ayrılır. Host isem halefimi herkese bildiririm.
    pub async fn ayril(self) {
        let ic = &self.ic;
        ic.ayriliyor.store(true, Ordering::SeqCst);
        ic.aktarimlar.hepsini_iptal();
        if let Some(y) = ic.yayinci.lock().expect("kilit").take() {
            y.kapat();
        }
        if ic.ben_host() {
            let (halef, uyeler) = {
                let d = ic.durum.lock().expect("kilit");
                (halef_sec(&d.uyeler, &[ic.dugum.id()]), d.uye_kontrolleri())
            };
            for k in uyeler {
                let _ = k.send(Kontrol::HostDegisti(halef));
            }
            // Mesajlar yola çıksın.
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        ic.host_gorevlerini_durdur();
        for g in std::mem::take(&mut *ic.gorevler.lock().expect("kilit")) {
            g.abort();
        }
        let baglantilar: Vec<Connection> = {
            let d = ic.durum.lock().expect("kilit");
            d.baglantilar.values().map(|b| b.conn.clone()).collect()
        };
        for c in baglantilar {
            c.close(0u32.into(), b"ayrildi");
        }
        ic.dugum.kapat().await;
    }
}

impl Durum {
    fn uye_kontrolleri(&self) -> Vec<mpsc::UnboundedSender<Kontrol>> {
        self.baglantilar.values().filter_map(|b| b.kontrol.clone()).collect()
    }

    /// Bağlantı ekler; aynı kişiyle eski bir bağlantı varsa kapatır.
    fn baglanti_ekle(&mut self, id: EndpointId, b: Baglanti) {
        if let Some(eski) = self.baglantilar.insert(id, b) {
            let yeni = &self.baglantilar[&id].conn;
            if eski.conn.stable_id() != yeni.stable_id() {
                eski.conn.close(0u32.into(), b"yenilendi");
            }
        }
    }

    /// Bağlantıyı sadece hâlâ aynı bağlantıysa siler (yenisiyle değiştirilmişse dokunmaz).
    fn baglanti_sil(&mut self, id: &EndpointId, conn: &Connection) -> Option<Baglanti> {
        if self.baglantilar.get(id).is_some_and(|b| b.conn.stable_id() == conn.stable_id()) {
            self.baglantilar.remove(id)
        } else {
            None
        }
    }
}

/// Halef: listede (katılma sırasıyla) host olabilir işaretli, hariç tutulmayan ilk kişi.
fn halef_sec(uyeler: &[UyeOzet], haric: &[EndpointId]) -> Option<EndpointId> {
    uyeler
        .iter()
        .filter(|u| !u.host && u.host_olabilir && !haric.contains(&u.id))
        .map(|u| u.id)
        .next()
}

impl Ic {
    fn gorev(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut g = self.gorevler.lock().expect("kilit");
        g.retain(|h| !h.is_finished());
        g.push(tokio::spawn(f));
    }

    fn host_gorevi(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        self.host_gorevleri.lock().expect("kilit").push(tokio::spawn(f));
    }

    fn host_gorevlerini_durdur(&self) {
        for g in std::mem::take(&mut *self.host_gorevleri.lock().expect("kilit")) {
            g.abort();
        }
    }

    fn ben_host(&self) -> bool {
        self.durum.lock().expect("kilit").host_id == Some(self.dugum.id())
    }

    fn olay(&self, o: OdaOlayi) {
        let _ = self.olay.send(o);
    }

    fn ad_bul(&self, id: &EndpointId) -> String {
        let d = self.durum.lock().expect("kilit");
        d.uyeler
            .iter()
            .find(|u| u.id == *id)
            .map(|u| u.ad.clone())
            .or_else(|| d.baglantilar.get(id).map(|b| b.ad.clone()))
            .unwrap_or_else(|| id.fmt_short().to_string())
    }

    /// Sesimin gideceği bağlantıları dağıtım moduna göre ayarla.
    fn hedefleri_guncelle(&self) {
        let ben = Some(self.dugum.id());
        let d = self.durum.lock().expect("kilit");
        let hedefler: Vec<Connection> = if d.host_id == ben || d.dagitim == Dagitim::Dogrudan {
            d.baglantilar.values().map(|b| b.conn.clone()).collect()
        } else {
            d.host_id
                .and_then(|h| d.baglantilar.get(&h))
                .map(|b| b.conn.clone())
                .into_iter()
                .collect()
        };
        drop(d);
        self.motor.hedefleri_ayarla(hedefler);
    }

    /// Yayın durumumu duyur: host isem listeyi yayınla, üye isem host'a bildir.
    fn yayin_duyur(&self, yayin: Option<YayinOzeti>) {
        let host_kontrol = {
            let mut d = self.durum.lock().expect("kilit");
            d.ben_yayin = yayin;
            d.host_kontrol.clone()
        };
        if self.ben_host() {
            self.durum_yayinla();
        } else if let Some(k) = host_kontrol {
            let _ = k.send(Kontrol::Yayin(yayin));
        }
    }

    /// Host: güncel üye listesini herkese yolla.
    fn durum_yayinla(&self) {
        let ben = self.dugum.id();
        let mut d = self.durum.lock().expect("kilit");
        let mut uyeler = vec![UyeOzet {
            id: ben,
            ad: self.takma_ad.clone(),
            host: true,
            host_olabilir: d.ben_host_olabilir,
            yayin: d.ben_yayin,
            dosya_alir: d.ben_dosya_alir,
        }];
        let sira = d.sira.clone();
        for id in sira {
            if let Some(b) = d.baglantilar.get(&id).filter(|b| b.kontrol.is_some()) {
                uyeler.push(UyeOzet {
                    id,
                    ad: b.ad.clone(),
                    host: false,
                    host_olabilir: b.host_olabilir,
                    yayin: b.yayin,
                    dosya_alir: b.dosya_alir,
                });
            }
        }
        d.dagitim = if uyeler.len() <= DOGRUDAN_SINIR { Dagitim::Dogrudan } else { Dagitim::HostUzerinden };
        let mesaj = Kontrol::Durum { uyeler: uyeler.clone(), dagitim: d.dagitim };
        d.uyeler = uyeler;
        for k in d.uye_kontrolleri() {
            let _ = k.send(mesaj.clone());
        }
    }
}

/// Odada host'u bul: DHT'de canlı host varsa bağlan, yoksa (izin varsa) host ol, yoksa bekle.
/// `haric`: bağlanılmayacak (ölü olduğu bilinen) host'lar.
async fn genel_arama(ic: Arc<Ic>, mut haric: Vec<EndpointId>) -> Result<()> {
    let mut uyari_verildi = false;
    loop {
        if ic.ayriliyor.load(Ordering::SeqCst) {
            bail!("odadan ayrılınıyor");
        }
        let kayit = ic.bulusma.host_oku().await.unwrap_or_else(|e| {
            tracing::warn!("DHT okunamadı: {e:#}");
            None
        });
        if let Some(k) = kayit.filter(|k| k.taze_mi() && k.host != ic.dugum.id() && !haric.contains(&k.host)) {
            match hosta_baglan(&ic, k.host).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    tracing::warn!("kayıttaki host'a bağlanılamadı: {e:#}");
                    haric.push(k.host);
                }
            }
        }
        if ic.durum.lock().expect("kilit").ben_host_olabilir {
            return host_ol(&ic).await;
        }
        if !uyari_verildi {
            ic.olay(OdaOlayi::HostAraniyor);
            uyari_verildi = true;
        }
        tokio::time::sleep(HOST_ARAMA_ARALIGI).await;
    }
}

/// Host'a bağlanıp üye ol.
async fn hosta_baglan(ic: &Arc<Ic>, host: EndpointId) -> Result<()> {
    let e = ic.dugum.baglan(host).await?;
    let (conn, ad, mut gonder, al) = e.parcala();
    let olabilir = ic.durum.lock().expect("kilit").ben_host_olabilir;
    ag::kontrol_yaz(&mut gonder, &Kontrol::Merhaba { host_olabilir: olabilir }).await?;
    host_baglantisi(ic.clone(), conn, ad, gonder, al);
    Ok(())
}

/// Host ol: kaydı DHT'ye yaz, host görevlerini başlat.
async fn host_ol(ic: &Arc<Ic>) -> Result<()> {
    let ben = ic.dugum.id();
    {
        let mut d = ic.durum.lock().expect("kilit");
        d.host_id = Some(ben);
        d.nesil += 1;
        d.host_kontrol = None;
        d.host_rtt = None;
        d.sira.clear();
    }
    ic.durum_yayinla();
    ic.hedefleri_guncelle();
    ic.olay(OdaOlayi::HostDegisti { ad: ic.takma_ad.clone(), ben: true });

    if let Err(e) = ic.bulusma.host_yaz(ben).await {
        // Yazamasak da host'uz; doğrudan bağlanan üyeler (devirde) bizi zaten biliyor.
        tracing::warn!("host kaydı DHT'ye yazılamadı: {e:#}");
    }
    ic.host_gorevlerini_durdur();
    ic.host_gorevi(host_kaydi_yenile(ic.clone()));
    ic.host_gorevi(cakisma_denetimi(ic.clone()));
    Ok(())
}

async fn host_kaydi_yenile(ic: Arc<Ic>) {
    let mut aralik = tokio::time::interval(YENILEME_ARALIGI);
    aralik.tick().await;
    loop {
        aralik.tick().await;
        if let Err(e) = ic.bulusma.host_yaz(ic.dugum.id()).await {
            tracing::warn!("host kaydı yenilenemedi: {e:#}");
        }
    }
}

/// Aynı anda iki host olduysak: DHT'de başka canlı bir host görürsem ve kimliği benimkinden
/// küçükse ona teslim olurum (üyelerimi de yönlendiririm). Büyükse kaydı geri yazarım.
async fn cakisma_denetimi(ic: Arc<Ic>) {
    let basla = Instant::now();
    loop {
        let bekle = if basla.elapsed() < Duration::from_secs(60) { 4 } else { 30 };
        tokio::time::sleep(Duration::from_secs(bekle)).await;
        let ben = ic.dugum.id();
        let Ok(Some(k)) = ic.bulusma.host_oku().await else { continue };
        if k.host == ben || !k.taze_mi() {
            continue;
        }
        if k.host.as_bytes() > ben.as_bytes() {
            // Kazanan benim: kaydı geri al.
            let _ = ic.bulusma.host_yaz(ben).await;
            continue;
        }
        // Kaybeden benim, ama önce diğer host gerçekten yaşıyor mu bakalım.
        let eski_uyeler: Vec<mpsc::UnboundedSender<Kontrol>> =
            ic.durum.lock().expect("kilit").uye_kontrolleri();
        match hosta_baglan(&ic, k.host).await {
            Ok(()) => {
                ic.olay(OdaOlayi::Bilgi("aynı anda iki host vardı; diğer host'a geçildi".into()));
                for u in eski_uyeler {
                    let _ = u.send(Kontrol::HostDegisti(Some(k.host)));
                }
                // Bu görev host görevidir; host_baglantisi host görevlerini durdurur (bu görev dahil).
                return;
            }
            Err(e) => {
                tracing::warn!("DHT'deki diğer host'a bağlanılamadı ({e:#}); host kalıyorum");
                let _ = ic.bulusma.host_yaz(ben).await;
            }
        }
    }
}

async fn kabul_dongusu(ic: Arc<Ic>) {
    while let Some(gelen) = ic.dugum.sonraki_gelen().await {
        let ic = ic.clone();
        tokio::spawn(async move {
            let e = match ic.dugum.gelen_dogrula(gelen).await {
                Ok(e) => e,
                Err(e) => {
                    ic.olay(OdaOlayi::Bilgi(format!("reddedilen bağlantı: {e:#}")));
                    return;
                }
            };
            let (conn, ad, gonder, mut al) = e.parcala();
            let ilk = tokio::time::timeout(ILK_MESAJ_SURESI, ag::kontrol_oku::<Kontrol>(&mut al)).await;
            match ilk {
                Ok(Ok(Some(Kontrol::Merhaba { host_olabilir }))) => {
                    // Beni host sanıyor. Devir anındaysam host olmamı biraz bekle.
                    let basla = Instant::now();
                    while !ic.ben_host() && basla.elapsed() < HALEF_BEKLEME {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    if ic.ben_host() {
                        yeni_uye(ic, conn, ad, gonder, al, host_olabilir);
                    } else {
                        conn.close(3u32.into(), b"host degilim");
                    }
                }
                Ok(Ok(Some(Kontrol::Es))) => dogrudan_es(ic, conn, ad, gonder, al),
                _ => conn.close(ag::kod::PROTOKOL_HATASI.into(), b"ilk mesaj bekleniyordu"),
            }
        });
    }
}

/// Host: yeni bir üye katıldı.
fn yeni_uye(ic: Arc<Ic>, conn: Connection, ad: String, gonder: SendStream, al: RecvStream, host_olabilir: bool) {
    let id = conn.remote_id();
    let (ktx, krx) = mpsc::unbounded_channel();
    {
        let mut d = ic.durum.lock().expect("kilit");
        d.baglanti_ekle(
            id,
            Baglanti { conn: conn.clone(), ad: ad.clone(), kontrol: Some(ktx.clone()), host_olabilir, yayin: None, dosya_alir: false },
        );
        if !d.sira.contains(&id) {
            d.sira.push(id);
        }
    }
    ic.olay(OdaOlayi::Katildi(ad));
    ic.durum_yayinla();
    ic.hedefleri_guncelle();

    ic.gorev(akis_kabul(ic.clone(), conn.clone()));
    ic.gorev(kontrol_yazici(gonder, krx));
    ic.gorev(host_kontrol_okuyucu(ic.clone(), id, al, ktx));
    let ic2 = ic.clone();
    ic.gorev(async move {
        datagram_okuyucu(ic2.clone(), conn.clone(), id).await;
        let silinen = {
            let mut d = ic2.durum.lock().expect("kilit");
            let s = d.baglanti_sil(&id, &conn);
            if s.is_some() {
                d.sira.retain(|x| *x != id);
            }
            s
        };
        if let Some(b) = silinen {
            ic2.motor.kaynak_sil(&kisa_id(&id));
            ic2.olay(OdaOlayi::Ayrildi(b.ad));
            if ic2.ben_host() {
                ic2.durum_yayinla();
            }
            ic2.hedefleri_guncelle();
        }
    });
}

/// Üye: host'a bağlandık.
fn host_baglantisi(ic: Arc<Ic>, conn: Connection, ad: String, gonder: SendStream, al: RecvStream) {
    let id = conn.remote_id();
    let (ktx, krx) = mpsc::unbounded_channel();
    let nesil = {
        let mut d = ic.durum.lock().expect("kilit");
        d.host_id = Some(id);
        d.nesil += 1;
        d.host_kontrol = Some(ktx.clone());
        d.host_rtt = None;
        d.sira.clear();
        d.baglanti_ekle(
            id,
            Baglanti { conn: conn.clone(), ad: ad.clone(), kontrol: None, host_olabilir: true, yayin: None, dosya_alir: false },
        );
        // Yayındaysam yeni host'a da bildir.
        if let Some(y) = d.ben_yayin {
            let _ = ktx.send(Kontrol::Yayin(Some(y)));
        }
        if d.ben_dosya_alir {
            let _ = ktx.send(Kontrol::DosyaAlir(true));
        }
        d.nesil
    };
    // Host değilim artık (çakışmada teslim olduysam host görevlerim dursun).
    ic.host_gorevlerini_durdur();
    ic.hedefleri_guncelle();
    ic.olay(OdaOlayi::HostDegisti { ad, ben: false });

    ic.gorev(akis_kabul(ic.clone(), conn.clone()));
    ic.gorev(kontrol_yazici(gonder, krx));
    {
        let ktx = ktx.clone();
        ic.gorev(async move {
            let baslangic = Instant::now();
            let mut aralik = tokio::time::interval(PING_ARALIGI);
            loop {
                aralik.tick().await;
                if ktx.send(Kontrol::Ping(baslangic.elapsed().as_micros() as u64)).is_err() {
                    break;
                }
            }
        });
    }
    ic.gorev(uye_kontrol_okuyucu(ic.clone(), al, nesil, id));
    let ic2 = ic.clone();
    ic.gorev(async move {
        datagram_okuyucu(ic2.clone(), conn.clone(), id).await;
        ic2.durum.lock().expect("kilit").baglanti_sil(&id, &conn);
        ic2.hedefleri_guncelle();
        host_kayboldu(ic2, nesil, id, None);
    });
}

/// Host gitti (bağlantı koptu ya da host devri bildirdi). Aynı nesilde sadece bir kez çalışır.
fn host_kayboldu(ic: Arc<Ic>, nesil: u64, eski: EndpointId, bildirilen: Option<Option<EndpointId>>) {
    if ic.ayriliyor.load(Ordering::SeqCst) {
        return;
    }
    let eski_ad = ic.ad_bul(&eski);
    let halef = {
        let mut d = ic.durum.lock().expect("kilit");
        if d.nesil != nesil {
            return; // zaten yeni bir duruma geçildi
        }
        d.nesil += 1;
        d.host_id = None;
        d.host_kontrol = None;
        d.host_rtt = None;
        // Eski host listeden çıksın.
        d.uyeler.retain(|u| u.id != eski);
        match bildirilen {
            Some(h) => h,
            None => halef_sec(&d.uyeler, &[eski]),
        }
    };
    ic.olay(OdaOlayi::Bilgi(format!("Host {eski_ad} ayrıldı, yeni host belirleniyor")));
    ic.motor.kaynak_sil(&kisa_id(&eski));

    let ic2 = ic.clone();
    ic.gorev(async move {
        let ben = ic2.dugum.id();
        if halef == Some(ben) {
            let _ = host_ol(&ic2).await;
            return;
        }
        if let Some(h) = halef {
            // Halef host olmayı üstlenirken birkaç kez dene.
            for _ in 0..4 {
                if hosta_baglan(&ic2, h).await.is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1500)).await;
            }
        }
        let mut haric = vec![eski];
        haric.extend(halef);
        if let Err(e) = genel_arama(ic2.clone(), haric).await {
            tracing::warn!("yeni host bulunamadı: {e:#}");
        }
    });
}

/// Üye: başka bir üyeyle doğrudan bağlantı kuruldu (biz aradık ya da o aradı).
fn dogrudan_es(ic: Arc<Ic>, conn: Connection, ad: String, gonder: SendStream, al: RecvStream) {
    let id = conn.remote_id();
    {
        let mut d = ic.durum.lock().expect("kilit");
        if d.baglantilar.contains_key(&id) {
            conn.close(0u32.into(), b"zaten bagli");
            return;
        }
        d.baglanti_ekle(id, Baglanti { conn: conn.clone(), ad, kontrol: None, host_olabilir: false, yayin: None, dosya_alir: false });
    }
    ic.hedefleri_guncelle();
    ic.gorev(akis_kabul(ic.clone(), conn.clone()));
    let ic2 = ic.clone();
    ic.gorev(async move {
        // Kontrol akışını açık tut (kapatılırsa karşı taraf bağlantıyı bitmiş sanmasın).
        let _tut = (gonder, al);
        datagram_okuyucu(ic2.clone(), conn.clone(), id).await;
        ic2.durum.lock().expect("kilit").baglanti_sil(&id, &conn);
        ic2.hedefleri_guncelle();
    });
}

/// Bağlantıda karşı tarafın açtığı yeni akışları karşılar (şimdilik: yayın izleme istekleri).
async fn akis_kabul(ic: Arc<Ic>, conn: Connection) {
    let id = conn.remote_id();
    while let Ok((gonder, mut al)) = conn.accept_bi().await {
        let ic = ic.clone();
        tokio::spawn(async move {
            let ilk = tokio::time::timeout(ILK_MESAJ_SURESI, ag::kontrol_oku::<Kontrol>(&mut al)).await;
            match ilk {
                Ok(Ok(Some(Kontrol::Izle))) => {
                    let yayinci = ic.yayinci.lock().expect("kilit").clone();
                    if let Some(y) = yayinci {
                        y.izleyici_ekle(id, gonder, al);
                        let ad = ic.ad_bul(&id);
                        ic.olay(OdaOlayi::Bilgi(format!("{ad} yayınını izliyor")));
                    }
                    // Yayın yoksa akışlar bırakılır; izleyici akışın bittiğini görür.
                }
                Ok(Ok(Some(Kontrol::Dosya(teklif)))) => {
                    let ad = ic.ad_bul(&id);
                    let ayar = AlimAyari {
                        acik: ic.durum.lock().expect("kilit").ben_dosya_alir,
                        klasor: ic.dosya_klasoru.lock().expect("kilit").clone(),
                    };
                    let ic2 = ic.clone();
                    dosya::al(ic.aktarimlar.clone(), id, ad.clone(), teklif, ayar, gonder, al, move |a| {
                        ic2.olay(OdaOlayi::DosyaTeklifi {
                            id: a.id,
                            kimden: ad,
                            dosya: a.dosya_adi.clone(),
                            boyut: a.boyut,
                        });
                    })
                    .await;
                }
                _ => {}
            }
        });
    }
}

async fn kontrol_yazici(mut gonder: SendStream, mut rx: mpsc::UnboundedReceiver<Kontrol>) {
    while let Some(m) = rx.recv().await {
        if ag::kontrol_yaz(&mut gonder, &m).await.is_err() {
            break;
        }
    }
}

async fn host_kontrol_okuyucu(ic: Arc<Ic>, uye: EndpointId, mut al: RecvStream, ktx: mpsc::UnboundedSender<Kontrol>) {
    while let Ok(Some(m)) = ag::kontrol_oku::<Kontrol>(&mut al).await {
        match m {
            Kontrol::Ping(t) => {
                let _ = ktx.send(Kontrol::Pong(t));
            }
            Kontrol::HostOlabilir(o) => {
                if let Some(b) = ic.durum.lock().expect("kilit").baglantilar.get_mut(&uye) {
                    b.host_olabilir = o;
                }
                ic.durum_yayinla();
            }
            Kontrol::Yayin(y) => {
                if let Some(b) = ic.durum.lock().expect("kilit").baglantilar.get_mut(&uye) {
                    b.yayin = y;
                }
                ic.durum_yayinla();
            }
            Kontrol::DosyaAlir(a) => {
                if let Some(b) = ic.durum.lock().expect("kilit").baglantilar.get_mut(&uye) {
                    b.dosya_alir = a;
                }
                ic.durum_yayinla();
            }
            _ => {}
        }
    }
}

async fn uye_kontrol_okuyucu(ic: Arc<Ic>, mut al: RecvStream, nesil: u64, host: EndpointId) {
    let baslangic = Instant::now();
    while let Ok(Some(m)) = ag::kontrol_oku::<Kontrol>(&mut al).await {
        if ic.durum.lock().expect("kilit").nesil != nesil {
            return;
        }
        match m {
            Kontrol::Durum { uyeler, dagitim } => {
                let ben = ic.dugum.id();
                let (katilan, ayrilan) = {
                    let mut d = ic.durum.lock().expect("kilit");
                    let ilk_liste = d.uyeler.is_empty();
                    let katilan: Vec<String> = if ilk_liste {
                        Vec::new()
                    } else {
                        uyeler
                            .iter()
                            .filter(|u| u.id != ben && !d.uyeler.iter().any(|e| e.id == u.id))
                            .map(|u| u.ad.clone())
                            .collect()
                    };
                    let ayrilan: Vec<UyeOzet> =
                        d.uyeler.iter().filter(|e| !uyeler.iter().any(|u| u.id == e.id)).cloned().collect();
                    d.uyeler = uyeler.clone();
                    d.dagitim = dagitim;
                    (katilan, ayrilan)
                };
                for a in katilan {
                    ic.olay(OdaOlayi::Katildi(a));
                }
                for u in ayrilan {
                    ic.motor.kaynak_sil(&kisa_id(&u.id));
                    ic.olay(OdaOlayi::Ayrildi(u.ad));
                }
                ic.hedefleri_guncelle();
                // Host üzerinden modda üyeler arası doğrudan bağlantıya gerek yok.
                if dagitim == Dagitim::Dogrudan {
                    eslere_baglan(&ic, &uyeler);
                }
            }
            Kontrol::Pong(t) => {
                let simdi = baslangic.elapsed().as_micros() as u64;
                ic.durum.lock().expect("kilit").host_rtt = Some(Duration::from_micros(simdi.saturating_sub(t)));
            }
            Kontrol::HostDegisti(yeni) => {
                host_kayboldu(ic.clone(), nesil, host, Some(yeni));
                return;
            }
            _ => {}
        }
    }
}

/// Listede olup bağlı olmadığım üyelere bağlan. Çift bağlantı olmasın diye
/// kimliği küçük olan arar, büyük olan bekler.
fn eslere_baglan(ic: &Arc<Ic>, uyeler: &[UyeOzet]) {
    let ben = ic.dugum.id();
    for u in uyeler {
        if u.host || u.id == ben || ben.as_bytes() >= u.id.as_bytes() {
            continue;
        }
        if ic.durum.lock().expect("kilit").baglantilar.contains_key(&u.id) {
            continue;
        }
        let ic = ic.clone();
        let hedef = u.id;
        tokio::spawn(async move {
            let sonuc: Result<()> = async {
                let e = ic.dugum.baglan(hedef).await?;
                let (conn, ad, mut gonder, al) = e.parcala();
                ag::kontrol_yaz(&mut gonder, &Kontrol::Es).await.context("eş mesajı")?;
                dogrudan_es(ic.clone(), conn, ad, gonder, al);
                Ok(())
            }
            .await;
            if let Err(e) = sonuc {
                ic.olay(OdaOlayi::Bilgi(format!("üyeye doğrudan bağlanılamadı: {e:#}")));
            }
        });
    }
}

/// Bir bağlantıdan gelen ses datagramlarını motora verir; host ise gerekirse diğerlerine iletir.
async fn datagram_okuyucu(ic: Arc<Ic>, conn: Connection, karsi: EndpointId) {
    let karsi_kisa = kisa_id(&karsi);
    while let Ok(dg) = conn.read_datagram().await {
        if dg.len() < 9 {
            continue;
        }
        let (karsi_host, ben_host, dagitim) = {
            let d = ic.durum.lock().expect("kilit");
            (d.host_id == Some(karsi), d.host_id == Some(ic.dugum.id()), d.dagitim)
        };
        // Sahtecilik önlemi: host dışındaki biri sadece kendi adına ses gönderebilir.
        if !karsi_host && dg[1..9] != karsi_kisa {
            continue;
        }
        ic.motor.paket_al(&dg);

        if ben_host && dagitim == Dagitim::HostUzerinden {
            let d = ic.durum.lock().expect("kilit");
            for (id, b) in &d.baglantilar {
                if *id != karsi && b.kontrol.is_some() {
                    let _ = b.conn.send_datagram(dg.clone());
                }
            }
        }
    }
}

/// Hata ayıklama için: oturumun özetini metin olarak döndürür.
pub fn ozet(o: &OdaOturumu) -> String {
    let mut s = format!(
        "{} | dağıtım: {:?}{}\n",
        if o.host_mu() { "HOST" } else { "üye" },
        o.dagitim(),
        o.host_rtt()
            .map(|r| format!(" | host ping: {:.1} ms", r.as_secs_f64() * 1000.0))
            .unwrap_or_default()
    );
    for u in o.uyeler() {
        s.push_str(&format!(
            "  {}{}{}{} ses %{} {}{}\n",
            if u.konusuyor { "🔊 " } else { "   " },
            u.ad,
            if u.host { " [host]" } else { "" },
            if u.host_olabilir { "" } else { " [host olamaz]" },
            u.ses_yuzde,
            if u.ben { "(sen)" } else { "" },
            if u.yol.is_empty() { String::new() } else { format!(" — {}", u.yol) },
        ));
    }
    s
}

#[cfg(test)]
mod testler {
    use super::*;

    fn uye(n: u8, host: bool, olabilir: bool) -> UyeOzet {
        let id = iroh::SecretKey::from_bytes(&[n; 32]).public();
        UyeOzet { id, ad: format!("U{n}"), host, host_olabilir: olabilir, yayin: None, dosya_alir: false }
    }

    #[test]
    fn halef_katilma_sirasina_gore_ilk_uygun_kisi() {
        let liste = vec![uye(1, true, true), uye(2, false, false), uye(3, false, true), uye(4, false, true)];
        assert_eq!(halef_sec(&liste, &[liste[0].id]), Some(liste[2].id));
        assert_eq!(halef_sec(&liste, &[liste[0].id, liste[2].id]), Some(liste[3].id));
    }

    #[test]
    fn kimse_host_olamazsa_halef_yok() {
        let liste = vec![uye(1, true, true), uye(2, false, false)];
        assert_eq!(halef_sec(&liste, &[liste[0].id]), None);
    }
}
