//! Ses motoru: cihazdan bağımsız çekirdek. Cihaz katmanı (`aygit`) ya da testler
//! `girdi_isle` / `cikti_doldur` çağırır; ağ katmanı `paket_al` çağırır.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use iroh::EndpointId;
use iroh::endpoint::Connection;

use super::islem::{IslemAyari, SesIslemci};
use super::jitter::{Cikis, JitterTamponu};
use super::kodek::{Cozucu, Kodlayici};
use super::CERCEVE;

/// Ses paketlerinde kaynağı belirten kısa kimlik (EndpointId'nin ilk 8 baytı).
pub type KisaId = [u8; 8];

pub fn kisa_id(id: &EndpointId) -> KisaId {
    id.as_bytes()[..8].try_into().expect("8 bayt")
}

/// Datagram türü.
pub const TUR_SES: u8 = 1;
/// Başlık: [tür 1][kaynak 8][sıra 4]
pub const BASLIK: usize = 13;

/// Bu seviyenin (RMS) altı sessizlik sayılır ve gönderilmez (~ -50 dBFS).
const SESSIZLIK_ESIGI: f32 = 0.003;
/// Konuşma bittikten sonra bu kadar çerçeve daha gönderilir (kelime sonları kesilmesin).
const SESSIZLIK_TOLERANSI: u32 = 30;
/// Son paketten bu kadar süre geçtiyse kişi "konuşmuyor" sayılır.
const KONUSMA_GOSTERGESI: Duration = Duration::from_millis(300);
/// Kişi başı kazanç sınırı: %500.
pub const MAKS_KAZANC: f32 = 5.0;

#[derive(Clone)]
pub struct SesMotoru {
    ic: Arc<Ic>,
}

struct Ic {
    benim: KisaId,
    gonderim: Mutex<Gonderim>,
    karistirici: Mutex<Karistirici>,
    mikrofon_kapali: AtomicBool,
    sagir: AtomicBool,
    /// Kendi mikrofon seviyem (f32 bitleri), arayüz göstergesi için.
    mikrofon_seviyesi: AtomicU32,
    /// Yankı giderme / gürültü bastırma. Mikrofon ve hoparlör geri çağrıları paylaşır.
    islem: Mutex<SesIslemci>,
    /// Son çerçevenin işlenme süresi (µs), ölçüm için.
    islem_suresi_us: AtomicU32,
}

struct Gonderim {
    kodlayici: Kodlayici,
    biriken: Vec<f32>,
    sira: u32,
    sessiz_cerceve: u32,
    hedefler: Vec<Connection>,
}

struct Kaynak {
    jitter: JitterTamponu,
    cozucu: Cozucu,
    son_paket: Instant,
}

struct Karistirici {
    kaynaklar: HashMap<KisaId, Kaynak>,
    kazanclar: HashMap<KisaId, f32>,
    artik: Vec<f32>,
    gecici: [f32; CERCEVE],
    toplam: [f32; CERCEVE],
}

/// Arayüz için bir konuşmacının anlık durumu.
#[derive(Clone, Debug)]
pub struct KaynakDurumu {
    pub kaynak: KisaId,
    pub konusuyor: bool,
    pub tampon_ms: u32,
}

impl SesMotoru {
    pub fn yeni(benim: &EndpointId) -> anyhow::Result<Self> {
        Ok(Self {
            ic: Arc::new(Ic {
                benim: kisa_id(benim),
                gonderim: Mutex::new(Gonderim {
                    kodlayici: Kodlayici::yeni()?,
                    biriken: Vec::with_capacity(CERCEVE * 4),
                    sira: 0,
                    sessiz_cerceve: SESSIZLIK_TOLERANSI,
                    hedefler: Vec::new(),
                }),
                karistirici: Mutex::new(Karistirici {
                    kaynaklar: HashMap::new(),
                    kazanclar: HashMap::new(),
                    artik: Vec::with_capacity(CERCEVE * 2),
                    gecici: [0.0; CERCEVE],
                    toplam: [0.0; CERCEVE],
                }),
                mikrofon_kapali: AtomicBool::new(false),
                sagir: AtomicBool::new(false),
                mikrofon_seviyesi: AtomicU32::new(0),
                // Varsayılan kapalı: testler ham sesle çalışır; uygulama kullanıcının ayarını verir.
                islem: Mutex::new(SesIslemci::yeni(IslemAyari::KAPALI)),
                islem_suresi_us: AtomicU32::new(0),
            }),
        })
    }

    /// Sesimin gideceği bağlantılar (doğrudan modda herkes, host modunda sadece host).
    pub fn hedefleri_ayarla(&self, hedefler: Vec<Connection>) {
        self.ic.gonderim.lock().expect("kilit").hedefler = hedefler;
    }

    /// Mikrofondan gelen mono 48 kHz örnekler. Mikrofon geri çağrısından çağrılır.
    pub fn girdi_isle(&self, ornekler: &[f32]) {
        let mut g = self.ic.gonderim.lock().expect("kilit");
        g.biriken.extend_from_slice(ornekler);
        let kapali = self.ic.mikrofon_kapali.load(Ordering::Relaxed);

        let mut cerceve = [0f32; CERCEVE];
        while g.biriken.len() >= CERCEVE {
            cerceve.copy_from_slice(&g.biriken[..CERCEVE]);
            g.biriken.drain(..CERCEVE);
            let sira = g.sira;
            g.sira = g.sira.wrapping_add(1);

            // Yankı/gürültü temizliği (mikrofon kapalıyken de: yankı giderici öğrenmeye devam etsin).
            let t0 = Instant::now();
            self.ic.islem.lock().expect("kilit").yakin(&mut cerceve);
            self.ic.islem_suresi_us.store(t0.elapsed().as_micros() as u32, Ordering::Relaxed);

            let rms = (cerceve.iter().map(|x| x * x).sum::<f32>() / CERCEVE as f32).sqrt();
            self.ic.mikrofon_seviyesi.store(rms.to_bits(), Ordering::Relaxed);

            if kapali {
                g.sessiz_cerceve = SESSIZLIK_TOLERANSI;
                continue;
            }
            if rms < SESSIZLIK_ESIGI {
                if g.sessiz_cerceve >= SESSIZLIK_TOLERANSI {
                    continue; // sessizlik: hiçbir şey gönderme (bant genişliği ve CPU tasarrufu)
                }
                g.sessiz_cerceve += 1;
            } else {
                g.sessiz_cerceve = 0;
            }
            if g.hedefler.is_empty() {
                continue;
            }

            let benim = self.ic.benim;
            let Ok(opus) = g.kodlayici.kodla(&cerceve) else { continue };
            let mut paket = Vec::with_capacity(BASLIK + opus.len());
            paket.push(TUR_SES);
            paket.extend_from_slice(&benim);
            paket.extend_from_slice(&sira.to_le_bytes());
            paket.extend_from_slice(opus);
            let paket = Bytes::from(paket);
            for h in &g.hedefler {
                // Engellemez; tıkanıklıkta eski datagramlar düşer (ses için doğru davranış).
                let _ = h.send_datagram(paket.clone());
            }
        }
    }

    /// Ağdan gelen ses datagramı. `kaynak` paketin içindeki göndericidir.
    pub fn paket_al(&self, datagram: &[u8]) -> Option<KisaId> {
        if datagram.len() <= BASLIK || datagram[0] != TUR_SES {
            return None;
        }
        let kaynak: KisaId = datagram[1..9].try_into().ok()?;
        if kaynak == self.ic.benim {
            return None;
        }
        let sira = u32::from_le_bytes(datagram[9..13].try_into().ok()?);
        let simdi = Instant::now();
        let mut k = self.ic.karistirici.lock().expect("kilit");
        let kay = match k.kaynaklar.entry(kaynak) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(Kaynak {
                jitter: JitterTamponu::default(),
                cozucu: Cozucu::yeni().ok()?,
                son_paket: simdi,
            }),
        };
        kay.son_paket = simdi;
        kay.jitter.ekle(sira, datagram[BASLIK..].to_vec(), simdi);
        Some(kaynak)
    }

    /// Hoparlöre gidecek mono 48 kHz örnekleri üretir. Hoparlör geri çağrısından çağrılır.
    pub fn cikti_doldur(&self, cikti: &mut [f32]) {
        let sagir = self.ic.sagir.load(Ordering::Relaxed);
        let mut k = self.ic.karistirici.lock().expect("kilit");
        let mut yazilan = 0;
        while yazilan < cikti.len() {
            if k.artik.is_empty() {
                k.cerceve_uret();
                // Hoparlörden gerçekten çıkacak ses yankı referansıdır (sağırken sessizlik).
                let referans = if sagir { [0.0; CERCEVE] } else { k.toplam };
                self.ic.islem.lock().expect("kilit").uzak(&referans);
            }
            let n = (cikti.len() - yazilan).min(k.artik.len());
            cikti[yazilan..yazilan + n].copy_from_slice(&k.artik[..n]);
            k.artik.drain(..n);
            yazilan += n;
        }
        if sagir {
            cikti.fill(0.0);
        }
    }

    /// Bir kişinin sesini ayarlar: 0.0 = %0, 1.0 = %100, 5.0 = %500.
    pub fn kazanc_ayarla(&self, kaynak: KisaId, kazanc: f32) {
        let kazanc = kazanc.clamp(0.0, MAKS_KAZANC);
        self.ic.karistirici.lock().expect("kilit").kazanclar.insert(kaynak, kazanc);
    }

    pub fn kazanc(&self, kaynak: &KisaId) -> f32 {
        let k = self.ic.karistirici.lock().expect("kilit");
        k.kazanclar.get(kaynak).copied().unwrap_or(1.0)
    }

    pub fn mikrofon_kapat(&self, kapali: bool) {
        self.ic.mikrofon_kapali.store(kapali, Ordering::Relaxed);
    }

    pub fn mikrofon_kapali_mi(&self) -> bool {
        self.ic.mikrofon_kapali.load(Ordering::Relaxed)
    }

    pub fn sagir_yap(&self, sagir: bool) {
        self.ic.sagir.store(sagir, Ordering::Relaxed);
    }

    pub fn sagir_mi(&self) -> bool {
        self.ic.sagir.load(Ordering::Relaxed)
    }

    /// Yankı giderme / gürültü bastırma ayarı (anında uygulanır).
    pub fn islem_ayarla(&self, ayar: IslemAyari) {
        self.ic.islem.lock().expect("kilit").ayarla(ayar);
    }

    pub fn islem_ayari(&self) -> IslemAyari {
        self.ic.islem.lock().expect("kilit").ayar()
    }

    /// Son mikrofon çerçevesinin temizlenme süresi.
    pub fn islem_suresi(&self) -> Duration {
        Duration::from_micros(self.ic.islem_suresi_us.load(Ordering::Relaxed) as u64)
    }

    pub fn mikrofon_seviyesi(&self) -> f32 {
        f32::from_bits(self.ic.mikrofon_seviyesi.load(Ordering::Relaxed))
    }

    pub fn kaynak_durumlari(&self) -> Vec<KaynakDurumu> {
        let k = self.ic.karistirici.lock().expect("kilit");
        k.kaynaklar
            .iter()
            .map(|(id, kay)| KaynakDurumu {
                kaynak: *id,
                konusuyor: kay.son_paket.elapsed() < KONUSMA_GOSTERGESI,
                tampon_ms: kay.jitter.hedef_ms(),
            })
            .collect()
    }

    /// Ayrılan birinin tamponunu temizler.
    pub fn kaynak_sil(&self, kaynak: &KisaId) {
        self.ic.karistirici.lock().expect("kilit").kaynaklar.remove(kaynak);
    }
}

impl Karistirici {
    fn cerceve_uret(&mut self) {
        self.toplam.fill(0.0);
        let Self { kaynaklar, kazanclar, gecici, toplam, artik } = self;
        for (id, kay) in kaynaklar.iter_mut() {
            let paket = match kay.jitter.al() {
                Cikis::Sessizlik => continue,
                Cikis::Kayip => None,
                Cikis::Paket(p) => Some(p),
            };
            kay.cozucu.coz(paket.as_deref(), gecici);
            let kazanc = kazanclar.get(id).copied().unwrap_or(1.0);
            if kazanc == 0.0 {
                continue;
            }
            for (t, g) in toplam.iter_mut().zip(gecici.iter()) {
                *t += g * kazanc;
            }
        }
        for x in toplam.iter_mut() {
            *x = yumusak_sinirla(*x);
        }
        artik.extend_from_slice(toplam);
    }
}

/// %100 üstü kazançta ve çok kişi aynı anda konuşunca patlamayı önler.
/// 0.8'e kadar dokunmaz, üstünü yumuşakça 1.0'a yaklaştırır.
fn yumusak_sinirla(x: f32) -> f32 {
    const ESIK: f32 = 0.8;
    let m = x.abs();
    if m <= ESIK {
        x
    } else {
        let fazla = (m - ESIK) / (1.0 - ESIK);
        x.signum() * (ESIK + (1.0 - ESIK) * fazla.tanh())
    }
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn sinirlayici_bire_ulasmaz() {
        for x in [0.5f32, 0.9, 2.0, 10.0, -10.0] {
            let y = yumusak_sinirla(x);
            assert!(y.abs() <= 1.0, "{x} -> {y}");
        }
        assert_eq!(yumusak_sinirla(0.5), 0.5);
    }
}
