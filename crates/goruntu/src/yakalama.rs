//! Yayıncı hattı: ekran/pencere yakalama → GPU ölçekleme → H.264 kodlama → çıkış.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D};
use windows::core::Interface;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, GraphicsCaptureItemType,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use crate::ayar::{Cozunurluk, bit_hizi, hedef_boyut};
use crate::islemci::Islemci;
use crate::mf::{DonanimKodlayici, Olay, mf_baslat};
use crate::yazilim::YazilimKodlayici;
use crate::{KodluKare, simdi_us};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kaynak {
    /// Ekran (1'den başlayan sıra).
    Ekran(usize),
    /// Uygulama penceresi (HWND).
    Pencere(usize),
}

#[derive(Clone, Debug)]
pub struct KaynakSecenegi {
    pub kaynak: Kaynak,
    pub ad: String,
}

/// Paylaşılabilecek ekranlar ve pencereler.
pub fn ekranlar() -> Vec<KaynakSecenegi> {
    Monitor::enumerate()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            let (w, h) = (m.width().unwrap_or(0), m.height().unwrap_or(0));
            let hz = m.refresh_rate().unwrap_or(0);
            KaynakSecenegi { kaynak: Kaynak::Ekran(i + 1), ad: format!("Ekran {} — {w}×{h}, {hz} Hz", i + 1) }
        })
        .collect()
}

pub fn pencereler() -> Vec<KaynakSecenegi> {
    let ben = std::process::id();
    Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.process_id().ok() != Some(ben))
        .filter_map(|p| {
            let baslik = p.title().ok()?.trim().to_string();
            if baslik.is_empty() || p.width().unwrap_or(0) < 50 || p.height().unwrap_or(0) < 50 {
                return None;
            }
            let surec = p.process_name().unwrap_or_default();
            let mut ad: String = baslik.chars().take(60).collect();
            if !surec.is_empty() {
                ad = format!("{ad} — {surec}");
            }
            Some(KaynakSecenegi { kaynak: Kaynak::Pencere(p.as_raw_hwnd() as usize), ad })
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct YayinAyari {
    pub kaynak: Kaynak,
    pub cozunurluk: Cozunurluk,
    pub fps: u32,
}

#[derive(Clone, Debug)]
pub struct YayinBilgisi {
    pub genislik: u32,
    pub yukseklik: u32,
    pub fps: u32,
    pub bit_hizi: u32,
    pub kodlayici: String,
    pub donanim: bool,
}

/// Yayın sırasında okunabilen sayaçlar.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sayaclar {
    pub kodlanan: u64,
    pub atlanan: u64,
    pub bayt: u64,
    /// Son karenin yakalanmasından kodlanmasının bitmesine kadar geçen süre.
    pub kodlama_gecikmesi_us: u64,
    pub kaynak_kapandi: bool,
}

struct Ortak {
    anahtar_istek: AtomicBool,
    dur: AtomicBool,
    kaynak_kapandi: AtomicBool,
    kodlanan: AtomicU64,
    atlanan: AtomicU64,
    bayt: AtomicU64,
    gecikme_us: AtomicU64,
    baslangic: Instant,
    baslangic_unix_us: u64,
}

impl Ortak {
    fn gecen_us(&self) -> u64 {
        self.baslangic.elapsed().as_micros() as u64
    }
}

pub type Cikis = Box<dyn FnMut(KodluKare) + Send>;

struct Gonder<T>(T);
// D3D11 nesneleri çok iş parçacıklı kullanılabilir (cihazda koruma açık).
unsafe impl<T> Send for Gonder<T> {}

enum Giris {
    Doku(Gonder<ID3D11Texture2D>, u64),
    Bellek(Vec<u8>, u64),
}

type Hazir = (YayinBilgisi, JoinHandle<()>);

struct Baslangic {
    ayar: YayinAyari,
    ortak: Arc<Ortak>,
    cikis: Mutex<Option<Cikis>>,
    hazir: Mutex<Option<SyncSender<Result<Hazir, String>>>>,
}

pub struct Yayin {
    kontrol: Option<CaptureControl<Yakalayici, anyhow::Error>>,
    ortak: Arc<Ortak>,
    pub bilgi: YayinBilgisi,
    kodlayici_is: Option<JoinHandle<()>>,
}

impl Yayin {
    /// Yayını başlatır. Kodlanan her kare `cikis`a verilir (kodlayıcı iş parçacığında).
    pub fn baslat(ayar: YayinAyari, cikis: Cikis) -> Result<Self> {
        let ortak = Arc::new(Ortak {
            anahtar_istek: AtomicBool::new(false),
            dur: AtomicBool::new(false),
            kaynak_kapandi: AtomicBool::new(false),
            kodlanan: AtomicU64::new(0),
            atlanan: AtomicU64::new(0),
            bayt: AtomicU64::new(0),
            gecikme_us: AtomicU64::new(0),
            baslangic: Instant::now(),
            baslangic_unix_us: simdi_us(),
        });
        let (hazir_tx, hazir_rx) = sync_channel(1);
        let bas = Arc::new(Baslangic {
            ayar: ayar.clone(),
            ortak: ortak.clone(),
            cikis: Mutex::new(Some(cikis)),
            hazir: Mutex::new(Some(hazir_tx)),
        });
        let kontrol = match ayar.kaynak {
            Kaynak::Ekran(i) => {
                let m = Monitor::from_index(i).map_err(|e| anyhow!("ekran bulunamadı: {e}"))?;
                baslat_ogesi(m, bas)?
            }
            Kaynak::Pencere(h) => {
                let p = Window::from_raw_hwnd(h as *mut std::ffi::c_void);
                if !p.is_valid() {
                    return Err(anyhow!("pencere artık yok"));
                }
                baslat_ogesi(p, bas)?
            }
        };
        match hazir_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok((bilgi, is))) => Ok(Self { kontrol: Some(kontrol), ortak, bilgi, kodlayici_is: Some(is) }),
            Ok(Err(e)) => {
                let _ = kontrol.stop();
                Err(anyhow!(e))
            }
            Err(_) => {
                ortak.dur.store(true, Ordering::SeqCst);
                let _ = kontrol.stop();
                Err(anyhow!("yakalama başlamadı (zaman aşımı)"))
            }
        }
    }

    /// Yeni izleyici geldi ya da kayıp oldu: bir sonraki kare anahtar kare olsun.
    pub fn anahtar_kare_iste(&self) {
        self.ortak.anahtar_istek.store(true, Ordering::SeqCst);
    }

    /// Başka iş parçacıklarından anahtar kare istemek için (ağ katmanına verilir).
    pub fn anahtar_kare_tetigi(&self) -> impl Fn() + Send + Sync + 'static {
        let o = self.ortak.clone();
        move || o.anahtar_istek.store(true, Ordering::SeqCst)
    }

    pub fn sayaclar(&self) -> Sayaclar {
        let o = &self.ortak;
        Sayaclar {
            kodlanan: o.kodlanan.load(Ordering::Relaxed),
            atlanan: o.atlanan.load(Ordering::Relaxed),
            bayt: o.bayt.load(Ordering::Relaxed),
            kodlama_gecikmesi_us: o.gecikme_us.load(Ordering::Relaxed),
            kaynak_kapandi: o.kaynak_kapandi.load(Ordering::Relaxed),
        }
    }

    pub fn durdur(mut self) {
        self.kapat();
    }

    fn kapat(&mut self) {
        self.ortak.dur.store(true, Ordering::SeqCst);
        if let Some(k) = self.kontrol.take() {
            let _ = k.stop();
        }
        if let Some(is) = self.kodlayici_is.take() {
            let _ = is.join();
        }
    }
}

impl Drop for Yayin {
    fn drop(&mut self) {
        self.kapat();
    }
}

fn baslat_ogesi<T>(oge: T, bas: Arc<Baslangic>) -> Result<CaptureControl<Yakalayici, anyhow::Error>>
where
    T: TryInto<GraphicsCaptureItemType> + Send + Clone + 'static,
{
    let aralik = Duration::from_micros(1_000_000 / bas.ayar.fps.max(1) as u64);
    let ayarlar = |kenarlik| {
        Settings::new(
            oge.clone(),
            CursorCaptureSettings::WithCursor,
            kenarlik,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Custom(aralik),
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            bas.clone(),
        )
    };
    // Sarı çerçevesiz dene; eski Windows'ta olmazsa varsayılanla.
    match Yakalayici::start_free_threaded(ayarlar(DrawBorderSettings::WithoutBorder)) {
        Ok(k) => Ok(k),
        Err(e) => {
            tracing::info!("çerçevesiz yakalama olmadı ({e}); varsayılanla deneniyor");
            Yakalayici::start_free_threaded(ayarlar(DrawBorderSettings::Default))
                .map_err(|e| anyhow!("ekran yakalama başlatılamadı: {e}"))
        }
    }
}

struct Yakalayici {
    islemci: Islemci,
    tx: SyncSender<Giris>,
    ortak: Arc<Ortak>,
    donanim: bool,
    min_aralik: Duration,
    son_kare: Option<Instant>,
}

impl GraphicsCaptureApiHandler for Yakalayici {
    type Flags = Arc<Baslangic>;
    type Error = anyhow::Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let bas = ctx.flags;
        let hazir = bas.hazir.lock().expect("kilit").take();
        let sonuc = (|| -> Result<(Self, Hazir)> {
            unsafe {
                // Kodlayıcı aynı cihazı başka iş parçacıklarından kullanacak.
                if let Ok(mt) = ctx.device.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }
            let kaynak_boyut = kaynak_boyutu(&bas.ayar.kaynak)?;
            let hedef = hedef_boyut(kaynak_boyut, bas.ayar.cozunurluk);
            let fps = bas.ayar.fps.max(1);
            let bit = bit_hizi(hedef.0, hedef.1, fps);
            let islemci = Islemci::yeni(&ctx.device, &ctx.device_context, hedef, fps)?;

            // Kuyrukta en fazla 1 kare: kodlayıcı yetişemezse eski kare beklemesin, yenisi atlanır.
            let (tx, rx) = sync_channel::<Giris>(1);
            let (ad_tx, ad_rx) = sync_channel::<(String, bool)>(1);
            let cikis = bas.cikis.lock().expect("kilit").take().context("çıkış yok")?;
            let cihaz = Gonder(ctx.device.clone());
            let ortak = bas.ortak.clone();
            let is = std::thread::Builder::new()
                .name("goruntu-kodlayici".into())
                .spawn(move || kodlayici_dongusu(cihaz, hedef, fps, bit, rx, cikis, ortak, ad_tx))?;
            let (kodlayici, donanim) =
                ad_rx.recv_timeout(Duration::from_secs(10)).context("kodlayıcı açılamadı")?;
            let bilgi = YayinBilgisi { genislik: hedef.0, yukseklik: hedef.1, fps, bit_hizi: bit, kodlayici, donanim };
            tracing::info!("yayın: {bilgi:?}");
            let y = Self {
                islemci,
                tx,
                ortak: bas.ortak.clone(),
                donanim,
                min_aralik: Duration::from_micros(1_000_000 / fps as u64 * 8 / 10),
                son_kare: None,
            };
            Ok((y, (bilgi, is)))
        })();
        match sonuc {
            Ok((y, h)) => {
                if let Some(t) = hazir {
                    let _ = t.send(Ok(h));
                }
                Ok(y)
            }
            Err(e) => {
                if let Some(t) = hazir {
                    let _ = t.send(Err(format!("{e:#}")));
                }
                Err(e)
            }
        }
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, kontrol: InternalCaptureControl) -> Result<(), Self::Error> {
        if self.ortak.dur.load(Ordering::Relaxed) {
            kontrol.stop();
            return Ok(());
        }
        let simdi = Instant::now();
        if self.son_kare.is_some_and(|s| simdi - s < self.min_aralik) {
            return Ok(());
        }
        self.son_kare = Some(simdi);
        let zaman = self.ortak.gecen_us();
        let doku = self.islemci.isle(frame.as_raw_texture())?;
        let giris = if self.donanim {
            Giris::Doku(Gonder(doku), zaman)
        } else {
            Giris::Bellek(self.islemci.oku_i420(&doku)?.to_vec(), zaman)
        };
        match self.tx.try_send(giris) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.ortak.atlanan.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => kontrol.stop(),
        }
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.ortak.kaynak_kapandi.store(true, Ordering::SeqCst);
        Ok(())
    }
}

fn kaynak_boyutu(k: &Kaynak) -> Result<(u32, u32)> {
    match *k {
        Kaynak::Ekran(i) => {
            let m = Monitor::from_index(i).map_err(|e| anyhow!("{e}"))?;
            Ok((m.width().map_err(|e| anyhow!("{e}"))?, m.height().map_err(|e| anyhow!("{e}"))?))
        }
        Kaynak::Pencere(h) => {
            let p = Window::from_raw_hwnd(h as *mut std::ffi::c_void);
            Ok((
                p.width().map_err(|e| anyhow!("{e}"))?.max(2) as u32,
                p.height().map_err(|e| anyhow!("{e}"))?.max(2) as u32,
            ))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn kodlayici_dongusu(
    cihaz: Gonder<ID3D11Device>,
    (w, h): (u32, u32),
    fps: u32,
    bit: u32,
    rx: Receiver<Giris>,
    mut cikis: Cikis,
    ortak: Arc<Ortak>,
    ad_tx: SyncSender<(String, bool)>,
) {
    let mut gonder = |veri: Vec<u8>, anahtar: bool, zaman: u64| {
        ortak.kodlanan.fetch_add(1, Ordering::Relaxed);
        ortak.bayt.fetch_add(veri.len() as u64, Ordering::Relaxed);
        ortak.gecikme_us.store(ortak.gecen_us().saturating_sub(zaman), Ordering::Relaxed);
        cikis(KodluKare { veri, anahtar, zaman_us: ortak.baslangic_unix_us + zaman });
    };

    // GORUNTU_YAZILIM=1: testte yazılım kodlayıcıyı zorla.
    let donanim = if std::env::var("GORUNTU_YAZILIM").is_ok() {
        Err(anyhow!("yazılım kodlayıcı istendi"))
    } else {
        mf_baslat().and_then(|_| DonanimKodlayici::yeni(&cihaz.0, w, h, fps, bit))
    };
    match donanim {
        Ok(k) => {
            let _ = ad_tx.send((k.ad.clone(), true));
            if let Err(e) = donanim_dongusu(&k, fps, &rx, &ortak, &mut gonder) {
                tracing::error!("donanım kodlayıcı hatası: {e:#}");
            }
            k.bitir();
        }
        Err(e) => {
            tracing::warn!("donanım kodlayıcı yok, yazılım kullanılacak: {e:#}");
            let mut k = match YazilimKodlayici::yeni(w, h, fps, bit) {
                Ok(k) => k,
                Err(e) => {
                    tracing::error!("{e:#}");
                    return;
                }
            };
            let _ = ad_tx.send(("OpenH264 (yazılım)".into(), false));
            let mut son: Option<Vec<u8>> = None;
            loop {
                if ortak.dur.load(Ordering::Relaxed) {
                    break;
                }
                let (veri, zaman) = match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Giris::Bellek(v, z)) => (v, z),
                    Ok(Giris::Doku(..)) => continue,
                    Err(RecvTimeoutError::Timeout) => match &son {
                        Some(v) if ortak.anahtar_istek.load(Ordering::Relaxed) => (v.clone(), ortak.gecen_us()),
                        _ => continue,
                    },
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                let zorla = ortak.anahtar_istek.swap(false, Ordering::SeqCst);
                match k.kodla(&veri, zorla) {
                    Ok(Some((v, anahtar))) => gonder(v, anahtar, zaman),
                    Ok(None) => {}
                    Err(e) => {
                        tracing::error!("{e:#}");
                        break;
                    }
                }
                son = Some(veri);
            }
        }
    }
}

fn donanim_dongusu(
    k: &DonanimKodlayici,
    fps: u32,
    rx: &Receiver<Giris>,
    ortak: &Ortak,
    gonder: &mut impl FnMut(Vec<u8>, bool, u64),
) -> Result<()> {
    let kare_suresi = 1_000_000 / fps as u64;
    let mut borc = 0u32; // kodlayıcının istediği ama henüz verilmemiş kare sayısı
    let mut son: Option<Gonder<ID3D11Texture2D>> = None;
    let mut son_zaman = 0u64;
    loop {
        if ortak.dur.load(Ordering::Relaxed) {
            return Ok(());
        }
        // Girdi borcumuz varsa olayları beklemeden topla; yoksa olay gelene kadar bekle.
        match k.olay_al(borc == 0)? {
            Some(Olay::GirdiIstiyor) => borc += 1,
            Some(Olay::CiktiHazir) => {
                if let Some((veri, anahtar, zaman)) = k.cikti_al()? {
                    gonder(veri, anahtar, zaman);
                }
            }
            Some(Olay::Diger) => {}
            None => {
                let giris = match rx.recv_timeout(Duration::from_millis(3)) {
                    Ok(Giris::Doku(d, z)) => Some((d, z)),
                    Ok(Giris::Bellek(..)) => None,
                    Err(RecvTimeoutError::Timeout) => match &son {
                        // Ekran durgunken yeni izleyiciye anahtar kare: son kareyi tekrar kodla.
                        Some(d) if ortak.anahtar_istek.load(Ordering::Relaxed) => {
                            Some((Gonder(d.0.clone()), ortak.gecen_us()))
                        }
                        _ => None,
                    },
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                };
                if let Some((d, z)) = giris {
                    let z = z.max(son_zaman + 1);
                    if ortak.anahtar_istek.swap(false, Ordering::SeqCst) {
                        k.anahtar_kare_zorla();
                    }
                    k.girdi_ver(&d.0, z, kare_suresi)?;
                    son_zaman = z;
                    son = Some(d);
                    borc -= 1;
                }
            }
        }
    }
}
