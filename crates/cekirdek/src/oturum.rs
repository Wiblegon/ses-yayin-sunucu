//! Oda oturumu: odaya katılma, host olma, üye listesi, üyeler arası doğrudan bağlantı ve ses.
//!
//! Dağıtım (karma model):
//! - Odada ≤ 8 kişi: herkes sesini herkese doğrudan gönderir (en düşük gecikme).
//! - Daha kalabalık: herkes sesini host'a gönderir, host diğerlerine iletir (karıştırmadan).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::ag::{self, Dugum, Eslesme};
use crate::bulusma::{Bulusma, YENILEME_ARALIGI};
use crate::oda::OdaAnahtari;
use crate::ses::aygit::{self, SesAygitlari};
use crate::ses::{KisaId, SesMotoru, kisa_id};

/// Bu sayıya kadar (dahil) herkes herkese doğrudan gönderir.
pub const DOGRUDAN_SINIR: usize = 8;
const PING_ARALIGI: Duration = Duration::from_secs(2);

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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Kontrol {
    Durum { uyeler: Vec<UyeOzet>, dagitim: Dagitim },
    Ping(u64),
    Pong(u64),
}

#[derive(Clone, Debug)]
pub enum OdaOlayi {
    Katildi(String),
    Ayrildi(String),
    HostAyrildi,
    Bilgi(String),
}

/// Arayüzde gösterilecek bir üye.
#[derive(Clone, Debug)]
pub struct UyeGorunum {
    pub id: EndpointId,
    pub ad: String,
    pub host: bool,
    pub ben: bool,
    pub konusuyor: bool,
    /// Sesi: 0-500 (%).
    pub ses_yuzde: u16,
    /// Bu kişiye bağlantı yolu ("doğrudan P2P, RTT 12 ms" gibi). Kendim için boş.
    pub yol: String,
}

pub struct KatilmaAyari {
    pub ad: String,
    pub sifre: String,
    pub takma_ad: String,
    /// "Host olabilenler" listesinde miyim?
    pub host_olabilir: bool,
    /// Mikrofon/hoparlör açılsın mı (testlerde kapalı).
    pub ses_aygitlari: bool,
}

struct Baglanti {
    conn: Connection,
    ad: String,
    /// Host tarafında: bu üyeye kontrol mesajı göndermek için.
    kontrol: Option<mpsc::UnboundedSender<Kontrol>>,
}

struct Durum {
    uyeler: Vec<UyeOzet>,
    dagitim: Dagitim,
    baglantilar: HashMap<EndpointId, Baglanti>,
    host_rtt: Option<Duration>,
}

struct Ic {
    dugum: Dugum,
    motor: SesMotoru,
    host_id: EndpointId,
    durum: Mutex<Durum>,
    olay: broadcast::Sender<OdaOlayi>,
    gorevler: Mutex<Vec<JoinHandle<()>>>,
}

pub struct OdaOturumu {
    ic: Arc<Ic>,
    _aygitlar: Option<SesAygitlari>,
    pub mikrofon_adi: Option<String>,
    pub hoparlor_adi: Option<String>,
}

impl OdaOturumu {
    /// Odaya katılır: canlı host varsa ona bağlanır, yoksa (izin varsa) host olur.
    pub async fn katil(ayar: KatilmaAyari) -> Result<Self> {
        let oda = OdaAnahtari::turet(&ayar.ad, &ayar.sifre)?;
        let dugum = Dugum::baslat(oda.clone(), &ayar.takma_ad).await?;
        dugum.hazir().await;
        let bulusma = Bulusma::yeni(oda)?;
        let motor = SesMotoru::yeni(&dugum.id())?;
        let (olay, _) = broadcast::channel(256);

        // Host'u bul ya da host ol.
        let (host_id, host_eslesme) = loop {
            let kayit = bulusma.host_oku().await?;
            if let Some(k) = kayit.filter(|k| k.taze_mi() && k.host != dugum.id()) {
                match dugum.baglan(k.host).await {
                    Ok(e) => break (k.host, Some(e)),
                    Err(e) => tracing::warn!("kayıttaki host'a bağlanılamadı: {e:#}"),
                }
            }
            if ayar.host_olabilir {
                bulusma.host_yaz(dugum.id()).await?;
                break (dugum.id(), None);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        };

        let ben_host = host_id == dugum.id();
        let ic = Arc::new(Ic {
            motor: motor.clone(),
            host_id,
            durum: Mutex::new(Durum {
                uyeler: if ben_host {
                    vec![UyeOzet { id: dugum.id(), ad: ayar.takma_ad.trim().to_string(), host: true }]
                } else {
                    Vec::new()
                },
                dagitim: Dagitim::Dogrudan,
                baglantilar: HashMap::new(),
                host_rtt: None,
            }),
            dugum,
            olay,
            gorevler: Mutex::new(Vec::new()),
        });

        // Gelen bağlantıları kabul et (host: yeni üyeler, üye: diğer üyelerden doğrudan bağlantılar).
        ic.gorev(kabul_dongusu(ic.clone()));

        if ben_host {
            ic.gorev(host_kaydi_yenile(bulusma, ic.dugum.id()));
        } else if let Some(e) = host_eslesme {
            host_baglantisi(ic.clone(), e);
        }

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
        self.ic.host_id == self.ic.dugum.id()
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
                    ben: u.id == ben,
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

    pub async fn ayril(self) {
        let gorevler = std::mem::take(&mut *self.ic.gorevler.lock().expect("kilit"));
        for g in gorevler {
            g.abort();
        }
        let baglantilar: Vec<Connection> = {
            let d = self.ic.durum.lock().expect("kilit");
            d.baglantilar.values().map(|b| b.conn.clone()).collect()
        };
        for c in baglantilar {
            c.close(0u32.into(), b"ayrildi");
        }
        self.ic.dugum.kapat().await;
    }
}

impl Ic {
    fn gorev(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        self.gorevler.lock().expect("kilit").push(tokio::spawn(f));
    }

    fn ben_host(&self) -> bool {
        self.host_id == self.dugum.id()
    }

    fn olay(&self, o: OdaOlayi) {
        let _ = self.olay.send(o);
    }

    /// Sesimin gideceği bağlantıları dağıtım moduna göre ayarla.
    fn hedefleri_guncelle(&self) {
        let d = self.durum.lock().expect("kilit");
        let hedefler: Vec<Connection> = if self.ben_host() || d.dagitim == Dagitim::Dogrudan {
            d.baglantilar.values().map(|b| b.conn.clone()).collect()
        } else {
            d.baglantilar.get(&self.host_id).map(|b| b.conn.clone()).into_iter().collect()
        };
        drop(d);
        self.motor.hedefleri_ayarla(hedefler);
    }

    /// Host: güncel üye listesini herkese yolla.
    fn durum_yayinla(&self) {
        let mut d = self.durum.lock().expect("kilit");
        let ben = self.dugum.id();
        let mut uyeler: Vec<UyeOzet> = d
            .uyeler
            .iter()
            .filter(|u| u.id == ben)
            .cloned()
            .collect();
        uyeler.extend(
            d.baglantilar
                .iter()
                .map(|(id, b)| UyeOzet { id: *id, ad: b.ad.clone(), host: false }),
        );
        d.dagitim = if uyeler.len() <= DOGRUDAN_SINIR {
            Dagitim::Dogrudan
        } else {
            Dagitim::HostUzerinden
        };
        let mesaj = Kontrol::Durum { uyeler: uyeler.clone(), dagitim: d.dagitim };
        d.uyeler = uyeler;
        for b in d.baglantilar.values() {
            if let Some(k) = &b.kontrol {
                let _ = k.send(mesaj.clone());
            }
        }
    }
}

async fn host_kaydi_yenile(bulusma: Bulusma, id: EndpointId) {
    let mut aralik = tokio::time::interval(YENILEME_ARALIGI);
    aralik.tick().await;
    loop {
        aralik.tick().await;
        if let Err(e) = bulusma.host_yaz(id).await {
            tracing::warn!("host kaydı yenilenemedi: {e:#}");
        }
    }
}

async fn kabul_dongusu(ic: Arc<Ic>) {
    while let Some(gelen) = ic.dugum.sonraki_gelen().await {
        let ic = ic.clone();
        tokio::spawn(async move {
            match ic.dugum.gelen_dogrula(gelen).await {
                Ok(e) if ic.ben_host() => yeni_uye(ic, e),
                Ok(e) => dogrudan_es(ic, e),
                Err(e) => ic.olay(OdaOlayi::Bilgi(format!("reddedilen bağlantı: {e:#}"))),
            }
        });
    }
}

/// Host: yeni bir üye katıldı.
fn yeni_uye(ic: Arc<Ic>, e: Eslesme) {
    let (conn, ad, gonder, al) = e.parcala();
    let id = conn.remote_id();
    let (ktx, krx) = mpsc::unbounded_channel();
    ic.durum.lock().expect("kilit").baglantilar.insert(
        id,
        Baglanti { conn: conn.clone(), ad: ad.clone(), kontrol: Some(ktx.clone()) },
    );
    ic.olay(OdaOlayi::Katildi(ad.clone()));
    ic.durum_yayinla();
    ic.hedefleri_guncelle();

    ic.gorev(kontrol_yazici(gonder, krx));
    ic.gorev(host_kontrol_okuyucu(al, ktx));
    let ic2 = ic.clone();
    ic.gorev(async move {
        datagram_okuyucu(ic2.clone(), conn.clone(), id).await;
        // Bağlantı kapandı.
        let ad = ic2.durum.lock().expect("kilit").baglantilar.remove(&id).map(|b| b.ad);
        ic2.motor.kaynak_sil(&kisa_id(&id));
        if let Some(ad) = ad {
            ic2.olay(OdaOlayi::Ayrildi(ad));
        }
        ic2.durum_yayinla();
        ic2.hedefleri_guncelle();
    });
}

/// Üye: host'a bağlandık.
fn host_baglantisi(ic: Arc<Ic>, e: Eslesme) {
    let (conn, ad, gonder, al) = e.parcala();
    let id = conn.remote_id();
    let (ktx, krx) = mpsc::unbounded_channel();
    ic.durum
        .lock()
        .expect("kilit")
        .baglantilar
        .insert(id, Baglanti { conn: conn.clone(), ad: ad.clone(), kontrol: None });
    ic.hedefleri_guncelle();
    ic.olay(OdaOlayi::Bilgi(format!("host'a bağlandı: {ad}")));

    ic.gorev(kontrol_yazici(gonder, krx));
    // Periyodik ping (host gecikmesini göstermek için).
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
    ic.gorev(uye_kontrol_okuyucu(ic.clone(), al, Instant::now()));
    let ic2 = ic.clone();
    ic.gorev(async move {
        datagram_okuyucu(ic2.clone(), conn.clone(), id).await;
        ic2.durum.lock().expect("kilit").baglantilar.remove(&id);
        ic2.hedefleri_guncelle();
        ic2.olay(OdaOlayi::HostAyrildi);
    });
}

/// Üye: başka bir üyeyle doğrudan bağlantı kuruldu (biz aradık ya da o aradı).
fn dogrudan_es(ic: Arc<Ic>, e: Eslesme) {
    let (conn, ad, gonder, al) = e.parcala();
    let id = conn.remote_id();
    {
        let mut d = ic.durum.lock().expect("kilit");
        if d.baglantilar.contains_key(&id) {
            return; // zaten bağlıyız
        }
        d.baglantilar.insert(id, Baglanti { conn: conn.clone(), ad, kontrol: None });
    }
    ic.hedefleri_guncelle();
    let ic2 = ic.clone();
    ic.gorev(async move {
        // Kontrol akışını açık tut (kapatılırsa karşı taraf bağlantıyı bitmiş sanmasın).
        let _tut = (gonder, al);
        datagram_okuyucu(ic2.clone(), conn.clone(), id).await;
        ic2.durum.lock().expect("kilit").baglantilar.remove(&id);
        ic2.hedefleri_guncelle();
    });
}

async fn kontrol_yazici(mut gonder: SendStream, mut rx: mpsc::UnboundedReceiver<Kontrol>) {
    while let Some(m) = rx.recv().await {
        if ag::kontrol_yaz(&mut gonder, &m).await.is_err() {
            break;
        }
    }
}

async fn host_kontrol_okuyucu(mut al: RecvStream, ktx: mpsc::UnboundedSender<Kontrol>) {
    while let Ok(Some(m)) = ag::kontrol_oku::<Kontrol>(&mut al).await {
        if let Kontrol::Ping(t) = m {
            let _ = ktx.send(Kontrol::Pong(t));
        }
    }
}

async fn uye_kontrol_okuyucu(ic: Arc<Ic>, mut al: RecvStream, baslangic: Instant) {
    while let Ok(Some(m)) = ag::kontrol_oku::<Kontrol>(&mut al).await {
        match m {
            Kontrol::Durum { uyeler, dagitim } => {
                let eski: Vec<EndpointId> = {
                    let d = ic.durum.lock().expect("kilit");
                    d.uyeler.iter().map(|u| u.id).collect()
                };
                for u in &uyeler {
                    if !eski.contains(&u.id) && u.id != ic.dugum.id() && !u.host {
                        ic.olay(OdaOlayi::Katildi(u.ad.clone()));
                    }
                }
                {
                    let mut d = ic.durum.lock().expect("kilit");
                    for eski_u in d.uyeler.clone() {
                        if !uyeler.iter().any(|u| u.id == eski_u.id) {
                            ic.olay(OdaOlayi::Ayrildi(eski_u.ad.clone()));
                            ic.motor.kaynak_sil(&kisa_id(&eski_u.id));
                        }
                    }
                    d.uyeler = uyeler.clone();
                    d.dagitim = dagitim;
                }
                ic.hedefleri_guncelle();
                // Host üzerinden modda üyeler arası doğrudan bağlantıya gerek yok.
                if dagitim == Dagitim::Dogrudan {
                    eslere_baglan(&ic, &uyeler);
                }
            }
            Kontrol::Pong(t) => {
                let simdi = baslangic.elapsed().as_micros() as u64;
                ic.durum.lock().expect("kilit").host_rtt =
                    Some(Duration::from_micros(simdi.saturating_sub(t)));
            }
            Kontrol::Ping(_) => {}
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
            match ic.dugum.baglan(hedef).await {
                Ok(e) => dogrudan_es(ic, e),
                Err(e) => ic.olay(OdaOlayi::Bilgi(format!("üyeye doğrudan bağlanılamadı: {e:#}"))),
            }
        });
    }
}

/// Bir bağlantıdan gelen ses datagramlarını motora verir; host ise gerekirse diğerlerine iletir.
async fn datagram_okuyucu(ic: Arc<Ic>, conn: Connection, karsi: EndpointId) {
    let karsi_kisa = kisa_id(&karsi);
    let karsi_host = karsi == ic.host_id;
    while let Ok(dg) = conn.read_datagram().await {
        if dg.len() < 9 {
            continue;
        }
        // Sahtecilik önlemi: host dışındaki biri sadece kendi adına ses gönderebilir.
        if !karsi_host && dg[1..9] != karsi_kisa {
            continue;
        }
        ic.motor.paket_al(&dg);

        if ic.ben_host() {
            let d = ic.durum.lock().expect("kilit");
            if d.dagitim == Dagitim::HostUzerinden {
                for (id, b) in &d.baglantilar {
                    if *id != karsi {
                        let _ = b.conn.send_datagram(dg.clone());
                    }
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
            "  {}{}{} ses %{} {}{}\n",
            if u.konusuyor { "🔊 " } else { "   " },
            u.ad,
            if u.host { " [host]" } else { "" },
            u.ses_yuzde,
            if u.ben { "(sen)" } else { "" },
            if u.yol.is_empty() { String::new() } else { format!(" — {}", u.yol) },
        ));
    }
    s
}
