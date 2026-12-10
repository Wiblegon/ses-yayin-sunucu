//! Ekran yayını aktarımı: yayıncı karelerini her izleyiciye doğrudan (P2P) gönderir.
//!
//! - İzleyici yayıncıya bir QUIC akışı açar ve `Izle` der. Yayıncı bu akıştan kareleri yollar,
//!   izleyici aynı akışın diğer yönünden her kare için "aldım" ve gerekirse "anahtar kare" der.
//! - Gecikme birikmesin diye uygulama düzeyinde akış denetimi: yolda (onaylanmamış) çok kare
//!   varsa yeni kareler atlanır; yol açılınca anahtar kareyle devam edilir. Böylece yavaş bir
//!   izleyici gecikmeyi büyütmez, sadece o izleyicide kare hızı düşer.
//! - Görüntü kodlamadan habersizdir: kareler bayt dizisidir (H.264).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::ag;

/// Odadaki herkese duyurulan yayın bilgisi.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct YayinOzeti {
    pub genislik: u32,
    pub yukseklik: u32,
    pub fps: u32,
}

/// Bir görüntü karesi.
#[derive(Clone, Debug)]
pub struct Kare {
    pub veri: Vec<u8>,
    pub anahtar: bool,
    /// Yayıncının saatine göre yakalanma anı (Unix µs).
    pub zaman_us: u64,
    pub sira: u32,
}

/// İzleyici → yayıncı mesajları (izleme akışında).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum IzleyiciMesaji {
    Alindi(u32),
    AnahtarKare,
}

const MAKS_KARE: usize = 32 << 20;
const BASLIK: usize = 17;
/// İzleyicinin kuyruğu (kare). Dolarsa kare atlanır.
const KUYRUK: usize = 8;

struct Izleyici {
    id: EndpointId,
    tx: mpsc::Sender<Arc<Kare>>,
    /// Bu izleyiciye en son gönderilen ve onaylanan kare sırası.
    gonderilen: Arc<AtomicU32>,
    onaylanan: Arc<AtomicU32>,
    anahtar_bekliyor: bool,
    gorev: JoinHandle<()>,
}

/// Yayıncı tarafı durum.
pub(crate) struct Yayinci {
    pub(crate) ozet: YayinOzeti,
    izleyiciler: Mutex<Vec<Izleyici>>,
    anahtar_istek: AtomicBool,
    tetik: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    sira: AtomicU32,
    son_otomatik_istek: Mutex<Option<std::time::Instant>>,
}

impl Yayinci {
    pub(crate) fn yeni(ozet: YayinOzeti) -> Arc<Self> {
        Arc::new(Self {
            ozet,
            izleyiciler: Mutex::new(Vec::new()),
            anahtar_istek: AtomicBool::new(false),
            tetik: Mutex::new(None),
            sira: AtomicU32::new(0),
            son_otomatik_istek: Mutex::new(None),
        })
    }

    fn anahtar_iste(&self) {
        self.anahtar_istek.store(true, Ordering::SeqCst);
        if let Some(t) = &*self.tetik.lock().expect("kilit") {
            t();
        }
    }

    /// Yolda en fazla bu kadar onaylanmamış kare olabilir (~200 ms'lik).
    fn yol_siniri(&self) -> u32 {
        (self.ozet.fps / 5).max(3)
    }

    fn kare_dagit(&self, kare: Kare) {
        let k = Arc::new(kare);
        let sinir = self.yol_siniri();
        let mut anahtar_gerek = false;
        let mut liste = self.izleyiciler.lock().expect("kilit");
        liste.retain(|i| !i.gorev.is_finished());
        for i in liste.iter_mut() {
            let yolda = i.gonderilen.load(Ordering::Relaxed).wrapping_sub(i.onaylanan.load(Ordering::Relaxed));
            if i.anahtar_bekliyor {
                if !k.anahtar || yolda > 1 {
                    anahtar_gerek |= yolda <= 1;
                    continue;
                }
                i.anahtar_bekliyor = false;
            } else if yolda >= sinir {
                // Bu izleyicinin yolu tıkalı: bekleyen kareler gidene kadar atla, sonra anahtar kare.
                i.anahtar_bekliyor = true;
                continue;
            }
            match i.tx.try_send(k.clone()) {
                Ok(()) => i.gonderilen.store(k.sira, Ordering::Relaxed),
                Err(mpsc::error::TrySendError::Full(_)) => i.anahtar_bekliyor = true,
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        drop(liste);
        if anahtar_gerek {
            // Kodlayıcıdaki birkaç kare yoldayken tekrar tekrar istemeyelim.
            let mut son = self.son_otomatik_istek.lock().expect("kilit");
            if son.is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(500)) {
                *son = Some(std::time::Instant::now());
                drop(son);
                self.anahtar_iste();
            }
        }
    }

    pub(crate) fn izleyici_ekle(self: &Arc<Self>, id: EndpointId, gonder: SendStream, al: RecvStream) {
        let (tx, rx) = mpsc::channel(KUYRUK);
        let gonderilen = Arc::new(AtomicU32::new(self.sira.load(Ordering::Relaxed)));
        let onaylanan = Arc::new(AtomicU32::new(self.sira.load(Ordering::Relaxed)));
        let ben = self.clone();
        let onay = onaylanan.clone();
        let gorev = tokio::spawn(async move {
            let yazici = izleyici_yazici(gonder, rx);
            let okuyucu = async {
                let mut al = al;
                while let Ok(Some(m)) = ag::kontrol_oku::<IzleyiciMesaji>(&mut al).await {
                    match m {
                        IzleyiciMesaji::Alindi(s) => onay.store(s, Ordering::Relaxed),
                        IzleyiciMesaji::AnahtarKare => ben.anahtar_iste(),
                    }
                }
            };
            tokio::select! {
                _ = yazici => {}
                _ = okuyucu => {}
            }
        });
        let mut liste = self.izleyiciler.lock().expect("kilit");
        // Aynı kişi yeniden izlemeye başladıysa eskisini kapat.
        liste.retain(|i| {
            if i.id == id {
                i.gorev.abort();
            }
            i.id != id
        });
        liste.push(Izleyici { id, tx, gonderilen, onaylanan, anahtar_bekliyor: true, gorev });
        drop(liste);
        self.anahtar_iste();
    }

    pub(crate) fn kapat(&self) {
        for i in self.izleyiciler.lock().expect("kilit").drain(..) {
            // Kuyruktakiler gitsin, sonra akış düzgün kapansın: sadece göndericiyi bırak.
            drop(i.tx);
        }
    }
}

async fn izleyici_yazici(mut gonder: SendStream, mut rx: mpsc::Receiver<Arc<Kare>>) {
    let mut baslik = [0u8; BASLIK];
    while let Some(k) = rx.recv().await {
        baslik[0..4].copy_from_slice(&(k.veri.len() as u32).to_le_bytes());
        baslik[4] = k.anahtar as u8;
        baslik[5..9].copy_from_slice(&k.sira.to_le_bytes());
        baslik[9..17].copy_from_slice(&k.zaman_us.to_le_bytes());
        if gonder.write_all(&baslik).await.is_err() || gonder.write_all(&k.veri).await.is_err() {
            return;
        }
    }
    let _ = gonder.finish();
    // Karşı taraf hepsini alana kadar bekle (yoksa bağlantı kapanırken son kareler kaybolur).
    let _ = gonder.stopped().await;
}

/// Uygulamanın kodlanmış kareleri verdiği uç. Bırakılınca (drop) yayın biter.
pub struct YayinVerici {
    pub(crate) yayinci: Arc<Yayinci>,
    pub(crate) bitir: Option<Box<dyn FnOnce() + Send>>,
}

impl YayinVerici {
    /// Kodlanmış bir kareyi izleyicilere gönderir (herhangi bir iş parçacığından).
    pub fn kare_gonder(&self, veri: Vec<u8>, anahtar: bool, zaman_us: u64) {
        let sira = self.yayinci.sira.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.yayinci.kare_dagit(Kare { veri, anahtar, zaman_us, sira });
    }

    /// Bir izleyici anahtar kare istediğinde çağrılacak işlev (kodlayıcıya iletmek için).
    pub fn anahtar_kare_tetigi(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.yayinci.tetik.lock().expect("kilit") = Some(Box::new(f));
        if self.yayinci.anahtar_istek.load(Ordering::SeqCst) {
            self.yayinci.anahtar_iste();
        }
    }

    pub fn izleyici_sayisi(&self) -> usize {
        let mut l = self.yayinci.izleyiciler.lock().expect("kilit");
        l.retain(|i| !i.gorev.is_finished());
        l.len()
    }

    pub fn ozet(&self) -> YayinOzeti {
        self.yayinci.ozet
    }
}

impl Drop for YayinVerici {
    fn drop(&mut self) {
        if let Some(b) = self.bitir.take() {
            b();
        }
    }
}

/// İzleyici tarafı: bir yayından gelen kareler. Bırakılınca izleme biter.
pub struct YayinAlici {
    rx: mpsc::Receiver<Kare>,
    istek: mpsc::UnboundedSender<IzleyiciMesaji>,
    gorevler: Vec<JoinHandle<()>>,
    pub yayinci: EndpointId,
}

impl YayinAlici {
    pub(crate) fn baslat(yayinci: EndpointId, gonder: SendStream, al: RecvStream) -> Self {
        let (tx, rx) = mpsc::channel(KUYRUK);
        let (istek, istek_rx) = mpsc::unbounded_channel();
        let istek2 = istek.clone();
        let okuyucu = tokio::spawn(async move {
            if let Err(e) = kare_okuyucu(al, tx, istek2).await {
                tracing::info!("yayın okuma bitti: {e:#}");
            }
        });
        let yazici = tokio::spawn(async move {
            let mut gonder = gonder;
            let mut rx = istek_rx;
            while let Some(m) = rx.recv().await {
                if ag::kontrol_yaz(&mut gonder, &m).await.is_err() {
                    break;
                }
            }
        });
        Self { rx, istek, gorevler: vec![okuyucu, yazici], yayinci }
    }

    /// Sıradaki kare. Yayın bittiyse `None`.
    pub async fn sonraki(&mut self) -> Option<Kare> {
        self.rx.recv().await
    }

    /// Senkron kod için (çözücü iş parçacığı). Yayın bittiyse `None`.
    pub fn sonraki_bekle(&mut self) -> Option<Kare> {
        self.rx.blocking_recv()
    }

    /// Başka bir iş parçacığından izlemeyi bitirmek için (bekleyen `sonraki_bekle` `None` döner).
    pub fn kapatici(&self) -> impl Fn() + Send + Sync + 'static {
        let tutamaclar: Vec<_> = self.gorevler.iter().map(|g| g.abort_handle()).collect();
        move || {
            for t in &tutamaclar {
                t.abort();
            }
        }
    }

    /// Çözücü bozuk kare gördü ya da kare kaçtı: yayıncıdan anahtar kare iste.
    pub fn anahtar_iste(&self) {
        let _ = self.istek.send(IzleyiciMesaji::AnahtarKare);
    }
}

impl Drop for YayinAlici {
    fn drop(&mut self) {
        for g in &self.gorevler {
            g.abort();
        }
    }
}

async fn kare_okuyucu(
    mut al: RecvStream,
    tx: mpsc::Sender<Kare>,
    istek: mpsc::UnboundedSender<IzleyiciMesaji>,
) -> Result<()> {
    let mut baslik = [0u8; BASLIK];
    let mut kayip_var = false;
    loop {
        if al.read_exact(&mut baslik).await.is_err() {
            return Ok(()); // yayın bitti
        }
        let uzunluk = u32::from_le_bytes(baslik[0..4].try_into().expect("4")) as usize;
        if uzunluk > MAKS_KARE {
            bail!("kare çok büyük: {uzunluk}");
        }
        let anahtar = baslik[4] != 0;
        let sira = u32::from_le_bytes(baslik[5..9].try_into().expect("4"));
        let zaman_us = u64::from_le_bytes(baslik[9..17].try_into().expect("8"));
        let mut veri = vec![0u8; uzunluk];
        al.read_exact(&mut veri).await.context("kare yarım kaldı")?;
        let _ = istek.send(IzleyiciMesaji::Alindi(sira));

        // Çözücü yetişemiyorsa kare atlanır; sonraki anahtar kareye kadar beklenir.
        if kayip_var && !anahtar {
            continue;
        }
        match tx.try_send(Kare { veri, anahtar, zaman_us, sira }) {
            Ok(()) => kayip_var = false,
            Err(mpsc::error::TrySendError::Full(_)) => {
                if !kayip_var {
                    kayip_var = true;
                    let _ = istek.send(IzleyiciMesaji::AnahtarKare);
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
        }
    }
}
