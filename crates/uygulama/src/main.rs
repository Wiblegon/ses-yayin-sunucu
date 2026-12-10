// Sürüm derlemesinde arka planda konsol penceresi açılmasın.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cekirdek::oturum::{Dagitim, KatilmaAyari, OdaOlayi, OdaOturumu, boyut_yaz};
use cekirdek::dosya::{AktarimDurumu, AktarimGorunum, Yon};
use cekirdek::ses::{GurultuSeviyesi, IslemAyari};
use cekirdek::sifre_uret;
use cekirdek::yayin::{YayinOzeti, YayinVerici};
use goruntu::yakalama::{self, KaynakSecenegi, Yayin, YayinAyari};
use goruntu::{Cozucu, Cozunurluk};
use slint::{Image, Model, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};

slint::include_modules!();

mod ayarlar;
type DepoYuvasi = Rc<RefCell<ayarlar::Depo>>;

/// Gelen dosya klasörü: test değişkeni > kayıtlı seçim > İndirilenler\Ses Yayin.
fn etkin_klasor(depo: &ayarlar::Depo) -> std::path::PathBuf {
    std::env::var_os("SES_YAYIN_DOSYA_KLASORU")
        .map(std::path::PathBuf::from)
        .or_else(|| depo.ayarlar.dosya_klasoru.clone())
        .unwrap_or_else(cekirdek::oturum::varsayilan_dosya_klasoru)
}

/// Benim ekran paylaşımım (sadece paylaşırken var; yokken hiçbir kaynak kullanmaz).
struct YayinDurumu {
    goruntu: Yayin,
    verici: Arc<Mutex<Option<YayinVerici>>>,
    son_olcum: Instant,
    son_bayt: u64,
    son_kare: u64,
}
type YayinYuvasi = Arc<Mutex<Option<YayinDurumu>>>;

/// İzlediğim yayın.
struct Izleme {
    nesil: u64,
    kapat: Box<dyn Fn() + Send + Sync>,
}
type IzlemeYuvasi = Arc<Mutex<Option<Izleme>>>;

/// Paylaşım panelindeki ekran/pencere listeleri.
#[derive(Default)]
struct Kaynaklar {
    ekranlar: Vec<KaynakSecenegi>,
    pencereler: Vec<KaynakSecenegi>,
}

/// Arayüzün ne sıklıkla oda durumunu okuduğu (konuşma göstergesi için yeterince hızlı).
const YENILEME: Duration = Duration::from_millis(120);
const MAKS_BILDIRIM: usize = 3;

type OturumYuvasi = Arc<Mutex<Option<OdaOturumu>>>;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,mainline=off".into()),
        )
        .init();

    // Ağ ve ses işleri için küçük bir arka plan çalışma zamanı.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("ses-yayin-ag")
        .build()?;

    let ui = AnaPencere::new()?;
    let oturum: OturumYuvasi = Arc::new(Mutex::new(None));

    let uyeler = Rc::new(VecModel::<Uye>::default());
    ui.set_uyeler(ModelRc::from(uyeler.clone()));
    ui.set_bildirimler(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));

    ui.on_sifre_uret(|| sifre_uret().into());

    // Kalıcı ayarları yükle ve alanlara yaz.
    let depo: DepoYuvasi = Rc::new(RefCell::new(ayarlar::Depo::ac()));
    {
        let d = depo.borrow();
        let a = &d.ayarlar;
        ui.set_sunucu_adi(a.sunucu_adi.clone().into());
        ui.set_takma_ad(a.takma_ad.clone().into());
        ui.set_sifreyi_hatirla(a.sifreyi_hatirla);
        if a.sifreyi_hatirla {
            if let Some(s) = a.sifre() {
                ui.set_sifre(s.into());
            }
        }
        ui.set_host_olabilir(a.host_olabilir);
        ui.set_dosya_alimi(a.dosya_alimi);
        ui.set_dosya_klasoru(etkin_klasor(&d).display().to_string().into());
        if Cozunurluk::addan(&a.cozunurluk).is_some() {
            ui.set_cozunurluk(a.cozunurluk.clone().into());
        }
        if goruntu::FPS_SECENEKLERI.iter().any(|f| f.to_string() == a.fps) {
            ui.set_fps(a.fps.clone().into());
        }
        ui.set_kaynak_modu(a.kaynak_modu.clamp(0, 1));
        let secenekler: Vec<SharedString> = GurultuSeviyesi::HEPSI.iter().map(|s| s.ad().into()).collect();
        ui.set_gurultu_secenekleri(ModelRc::from(Rc::new(VecModel::from(secenekler))));
        ui.set_yanki_giderme(a.ses_islem.yanki_giderme);
        ui.set_otomatik_kazanc(a.ses_islem.otomatik_kazanc);
        ui.set_gurultu(a.ses_islem.gurultu.ad().into());
        if !d.yazabilir() {
            tracing::warn!("başka bir pencere açık: bu pencere ayarları kaydetmez, geçici kimlik kullanır");
        }
    }
    // Kişi sesleri sürükleme sırasında çok sık değişir: toplu kaydet.
    let kaydet_bekliyor = Rc::new(std::cell::Cell::new(false));
    // Bu oturumda kayıtlı sesi uygulanmış kişiler.
    let ses_uygulanan: Rc<RefCell<std::collections::HashSet<String>>> = Rc::default();

    // Katıl
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let rt = rt.handle().clone();
        let depo = depo.clone();
        ui.on_katil(move || {
            let Some(ui) = zayif.upgrade() else { return };
            ui.set_hata("".into());
            ui.set_sayfa(1);
            let takma_ad = ui.get_takma_ad().trim().to_string();
            ui.set_ben_harf(bas_harf(&takma_ad).into());
            let sifre = ui.get_sifre().trim().to_string();
            let islem = islem_ayari_oku(&ui);
            let mut d = depo.borrow_mut();
            d.ayarlar.sunucu_adi = ui.get_sunucu_adi().trim().to_string();
            d.ayarlar.takma_ad = takma_ad.clone();
            d.ayarlar.host_olabilir = ui.get_host_olabilir();
            d.ayarlar.sifreyi_hatirla = ui.get_sifreyi_hatirla();
            d.ayarlar.sifre_ayarla(if ui.get_sifreyi_hatirla() { Some(&sifre) } else { None });
            d.kaydet();
            let ayar = KatilmaAyari {
                ad: ui.get_sunucu_adi().to_string(),
                sifre,
                takma_ad,
                host_olabilir: ui.get_host_olabilir(),
                ses_aygitlari: true,
                dosya_alimi: ui.get_dosya_alimi(),
                dosya_klasoru: etkin_klasor(&d),
                kimlik: d.kimlik,
            };
            drop(d);
            let zayif = zayif.clone();
            let oturum = oturum.clone();
            let rt2 = rt.clone();
            rt.spawn(async move {
                match OdaOturumu::katil(ayar).await {
                    Ok(o) => {
                        o.motor().islem_ayarla(islem);
                        let mut olaylar = o.olaylar();
                        let host = o.host_mu();
                        *oturum.lock().expect("kilit") = Some(o);
                        // Olayları bildirim olarak arayüze aktar.
                        let zayif2 = zayif.clone();
                        rt2.spawn(async move {
                            loop {
                                let metin = match olaylar.recv().await {
                                    Ok(OdaOlayi::Katildi(ad)) => format!("→ {ad} odaya katıldı"),
                                    Ok(OdaOlayi::Ayrildi(ad)) => format!("← {ad} odadan ayrıldı"),
                                    Ok(OdaOlayi::HostDegisti { ben: true, .. }) => "👑 Artık host sensin".into(),
                                    Ok(OdaOlayi::HostDegisti { ad, ben: false }) => format!("👑 Host: {ad}"),
                                    Ok(OdaOlayi::HostAraniyor) => {
                                        "⏳ Odada host yok; host olabilen biri bekleniyor".into()
                                    }
                                    Ok(OdaOlayi::DosyaTeklifi { kimden, dosya, boyut, .. }) => {
                                        format!("📄 {kimden} dosya göndermek istiyor: {dosya} ({})", boyut_yaz(boyut))
                                    }
                                    Ok(OdaOlayi::Bilgi(m)) => m,
                                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(_) => break,
                                };
                                let _ = zayif2.upgrade_in_event_loop(move |ui| bildirim_ekle(&ui, metin));
                            }
                        });
                        let _ = zayif.upgrade_in_event_loop(move |ui| {
                            ui.set_sayfa(2);
                            bildirim_ekle(
                                &ui,
                                if host { "Odada kimse yoktu: host sensin".into() } else { "Odaya bağlandın".into() },
                            );
                        });
                    }
                    Err(e) => {
                        let mesaj = format!("Katılınamadı: {e:#}");
                        let _ = zayif.upgrade_in_event_loop(move |ui| {
                            ui.set_hata(mesaj.into());
                            ui.set_sayfa(0);
                        });
                    }
                }
            });
        });
    }

    // Mikrofon / sağır
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        ui.on_mik_degistir(move || {
            let Some(ui) = zayif.upgrade() else { return };
            let kapali = !ui.get_mik_kapali();
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.mikrofon_kapat(kapali);
            }
            ui.set_mik_kapali(kapali);
        });
    }
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        ui.on_sagir_degistir(move || {
            let Some(ui) = zayif.upgrade() else { return };
            let sagir = !ui.get_sagir();
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.sagir_yap(sagir);
                // Discord'daki gibi: sağırken mikrofon da kapanır.
                o.mikrofon_kapat(sagir || ui.get_mik_kapali());
            }
            ui.set_sagir(sagir);
        });
    }

    // Host olabilenler listesine kendini ekle/çıkar (odadayken)
    {
        let oturum = oturum.clone();
        let depo = depo.clone();
        ui.on_host_olabilir_degistir(move |olabilir| {
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.host_olabilir_ayarla(olabilir);
            }
            let mut d = depo.borrow_mut();
            d.ayarlar.host_olabilir = olabilir;
            d.kaydet();
        });
    }

    // Sağ tık → ses %0-500 (kişiye göre hatırlanır)
    {
        let oturum = oturum.clone();
        let depo = depo.clone();
        let kaydet_bekliyor = kaydet_bekliyor.clone();
        ui.on_ses_ayarla(move |id_metin, yuzde| {
            let Ok(id) = id_metin.parse::<iroh::EndpointId>() else { return };
            let yuzde = yuzde.clamp(0, 500) as u16;
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.ses_ayarla(&id, yuzde);
            }
            depo.borrow_mut().ayarlar.kisi_sesi_ayarla(&id_metin, yuzde);
            kaydet_bekliyor.set(true);
        });
    }

    // Mikrofon temizleme ayarları (anında uygulanır ve kaydedilir)
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let depo = depo.clone();
        ui.on_ses_islem_degisti(move || {
            let Some(ui) = zayif.upgrade() else { return };
            let islem = islem_ayari_oku(&ui);
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.motor().islem_ayarla(islem);
            }
            let mut d = depo.borrow_mut();
            d.ayarlar.ses_islem = islem;
            d.kaydet();
        });
    }

    // Gelen dosya klasörü seçimi
    {
        let zayif = ui.as_weak();
        ui.on_klasor_degistir(move || {
            let zayif = zayif.clone();
            std::thread::spawn(move || {
                if let Some(k) = rfd::FileDialog::new().set_title("Gelen dosyaların kaydedileceği klasör").pick_folder() {
                    let k = k.display().to_string();
                    let _ = zayif.upgrade_in_event_loop(move |ui| ui.invoke_klasor_secildi(k.into()));
                }
            });
        });
    }
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let depo = depo.clone();
        ui.on_klasor_secildi(move |k| {
            let yol = std::path::PathBuf::from(k.as_str());
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.dosya_klasoru_ayarla(yol.clone());
            }
            let mut d = depo.borrow_mut();
            d.ayarlar.dosya_klasoru = Some(yol);
            d.kaydet();
            if let Some(ui) = zayif.upgrade() {
                ui.set_dosya_klasoru(etkin_klasor(&d).display().to_string().into());
            }
        });
    }

    // ---- Dosya paylaşımı ----
    let aktarimlar = Rc::new(VecModel::<Aktarim>::default());
    ui.set_aktarimlar(ModelRc::from(aktarimlar.clone()));
    {
        let oturum = oturum.clone();
        let depo = depo.clone();
        ui.on_dosya_alimi_degistir(move |acik| {
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.dosya_alimi_ayarla(acik);
            }
            let mut d = depo.borrow_mut();
            d.ayarlar.dosya_alimi = acik;
            d.kaydet();
        });
    }
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let rt = rt.handle().clone();
        ui.on_dosya_gonder(move |id| {
            let Ok(kime) = id.parse::<iroh::EndpointId>() else { return };
            let (zayif, oturum, rt) = (zayif.clone(), oturum.clone(), rt.clone());
            // Dosya seçme penceresi kendi iş parçacığında (arayüz donmasın).
            std::thread::spawn(move || {
                // Test kancası: dosya seçme penceresi yerine bu dosya.
                let dosyalar = match std::env::var_os("SES_YAYIN_TEST_DOSYA") {
                    Some(d) => Some(vec![std::path::PathBuf::from(d)]),
                    None => rfd::FileDialog::new().set_title("Gönderilecek dosyaları seç").pick_files(),
                };
                let Some(dosyalar) = dosyalar else { return };
                let _rt = rt.enter();
                let mut hatalar = Vec::new();
                if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                    for d in dosyalar {
                        if let Err(e) = o.dosya_gonder(kime, d) {
                            hatalar.push(format!("Gönderilemedi: {e:#}"));
                        }
                    }
                }
                for h in hatalar {
                    tracing_hata(&zayif, h);
                }
            });
        });
    }
    {
        let oturum = oturum.clone();
        ui.on_aktarim_karar(move |id, kabul| {
            if let (Ok(id), Some(o)) = (id.parse::<u64>(), oturum.lock().expect("kilit").as_ref()) {
                o.aktarim_karar(id, kabul);
            }
        });
    }
    {
        let oturum = oturum.clone();
        ui.on_aktarim_iptal(move |id| {
            if let (Ok(id), Some(o)) = (id.parse::<u64>(), oturum.lock().expect("kilit").as_ref()) {
                o.aktarim_iptal(id);
            }
        });
    }
    {
        let oturum = oturum.clone();
        ui.on_aktarim_kaldir(move |id| {
            if let (Ok(id), Some(o)) = (id.parse::<u64>(), oturum.lock().expect("kilit").as_ref()) {
                o.aktarim_kaldir(id);
            }
        });
    }
    {
        let oturum = oturum.clone();
        ui.on_aktarim_goster(move |id| {
            let Ok(id) = id.parse::<u64>() else { return };
            let yol = oturum.lock().expect("kilit").as_ref().and_then(|o| {
                o.aktarimlar().into_iter().find(|a| a.id == id).and_then(|a| match a.durum {
                    AktarimDurumu::Tamam(y) => Some(y),
                    _ => None,
                })
            });
            if let Some(y) = yol {
                klasorde_goster(&y);
            }
        });
    }

    // ---- Ekran paylaşımı ----
    let yayin: YayinYuvasi = Arc::new(Mutex::new(None));
    let izleme: IzlemeYuvasi = Arc::new(Mutex::new(None));
    let izleme_nesli = Arc::new(AtomicU64::new(0));
    let kaynaklar = Rc::new(RefCell::new(Kaynaklar::default()));

    {
        let zayif = ui.as_weak();
        let kaynaklar = kaynaklar.clone();
        ui.on_paylasim_ac(move || {
            let Some(ui) = zayif.upgrade() else { return };
            kaynaklari_yenile(&ui, &mut kaynaklar.borrow_mut(), true);
        });
    }
    {
        let zayif = ui.as_weak();
        let kaynaklar = kaynaklar.clone();
        ui.on_pencere_yenile(move || {
            let Some(ui) = zayif.upgrade() else { return };
            kaynaklari_yenile(&ui, &mut kaynaklar.borrow_mut(), false);
        });
    }
    {
        let zayif = ui.as_weak();
        let kaynaklar = kaynaklar.clone();
        let oturum = oturum.clone();
        let yayin = yayin.clone();
        let depo = depo.clone();
        ui.on_yayin_baslat(move || {
            let Some(ui) = zayif.upgrade() else { return };
            let k = kaynaklar.borrow();
            let secim = if ui.get_kaynak_modu() == 0 {
                k.ekranlar.get(ui.get_secili_ekran().max(0) as usize)
            } else {
                k.pencereler.get(ui.get_secili_pencere().max(0) as usize)
            };
            let Some(secim) = secim.cloned() else {
                bildirim_ekle(&ui, "Paylaşılacak kaynak seçilmedi".into());
                return;
            };
            let ayar = YayinAyari {
                kaynak: secim.kaynak,
                cozunurluk: Cozunurluk::addan(&ui.get_cozunurluk()).unwrap_or(Cozunurluk::K2),
                fps: ui.get_fps().parse().unwrap_or(60),
            };
            {
                let mut d = depo.borrow_mut();
                d.ayarlar.cozunurluk = ui.get_cozunurluk().to_string();
                d.ayarlar.fps = ui.get_fps().to_string();
                d.ayarlar.kaynak_modu = ui.get_kaynak_modu();
                d.kaydet();
            }
            ui.set_yayin_durumu("Başlatılıyor...".into());
            let (zayif, oturum, yayin) = (zayif.clone(), oturum.clone(), yayin.clone());
            // Yakalama/kodlayıcı açılışı birkaç yüz ms sürer: arayüzü bekletme.
            std::thread::spawn(move || yayin_baslat(ayar, secim.ad, zayif, oturum, yayin));
        });
    }
    {
        let zayif = ui.as_weak();
        let yayin = yayin.clone();
        ui.on_yayin_durdur(move || {
            yayini_durdur(&yayin);
            if let Some(ui) = zayif.upgrade() {
                ui.set_yayinda(false);
                bildirim_ekle(&ui, "Ekran paylaşımı durduruldu".into());
            }
        });
    }
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let izleme = izleme.clone();
        let nesil = izleme_nesli.clone();
        let rt = rt.handle().clone();
        ui.on_izle(move |id| {
            let Some(ui) = zayif.upgrade() else { return };
            let Ok(yayinci) = id.parse::<iroh::EndpointId>() else { return };
            izlemeyi_birak(&ui, &izleme);
            let (gelecek, ad) = {
                let kilit = oturum.lock().expect("kilit");
                let Some(o) = kilit.as_ref() else { return };
                let ad = o.uyeler().into_iter().find(|u| u.id == yayinci).map(|u| u.ad).unwrap_or_default();
                (o.izle(yayinci), ad)
            };
            let bu_nesil = nesil.fetch_add(1, Ordering::SeqCst) + 1;
            ui.set_izlenen_id(id.clone());
            ui.set_izlenen_ad(ad.into());
            ui.set_izleme_bilgi("Bağlanılıyor...".into());
            let (zayif, izleme, nesil) = (zayif.clone(), izleme.clone(), nesil.clone());
            rt.spawn(async move {
                match gelecek.await {
                    Ok(alici) => {
                        if nesil.load(Ordering::SeqCst) != bu_nesil {
                            return; // bu arada başka yayına geçildi
                        }
                        *izleme.lock().expect("kilit") =
                            Some(Izleme { nesil: bu_nesil, kapat: Box::new(alici.kapatici()) });
                        std::thread::Builder::new()
                            .name("yayin-cozucu".into())
                            .spawn(move || izleme_dongusu(alici, id, bu_nesil, zayif, izleme))
                            .ok();
                    }
                    Err(e) => {
                        let m = format!("Yayın açılamadı: {e:#}");
                        let _ = zayif.upgrade_in_event_loop(move |ui| {
                            ui.set_izlenen_id("".into());
                            bildirim_ekle(&ui, m);
                        });
                    }
                }
            });
        });
    }
    {
        let zayif = ui.as_weak();
        let izleme = izleme.clone();
        let nesil = izleme_nesli.clone();
        ui.on_izlemeyi_birak(move || {
            nesil.fetch_add(1, Ordering::SeqCst);
            if let Some(ui) = zayif.upgrade() {
                izlemeyi_birak(&ui, &izleme);
            }
        });
    }

    // Ayrıl
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let rt = rt.handle().clone();
        let uyeler = uyeler.clone();
        let yayin = yayin.clone();
        let izleme = izleme.clone();
        let nesil = izleme_nesli.clone();
        let aktarimlar = aktarimlar.clone();
        let ses_uygulanan = ses_uygulanan.clone();
        ui.on_ayril(move || {
            aktarimlar.set_vec(Vec::new());
            ses_uygulanan.borrow_mut().clear();
            yayini_durdur(&yayin);
            nesil.fetch_add(1, Ordering::SeqCst);
            if let Some(ui) = zayif.upgrade() {
                izlemeyi_birak(&ui, &izleme);
                ui.set_yayinda(false);
            }
            if let Some(o) = oturum.lock().expect("kilit").take() {
                rt.spawn(o.ayril());
            }
            uyeler.set_vec(Vec::new());
            if let Some(ui) = zayif.upgrade() {
                ui.set_sayfa(0);
                ui.set_mik_kapali(false);
                ui.set_sagir(false);
                ui.set_durum_metni("".into());
                bildirimleri_temizle(&ui);
            }
        });
    }

    // Oda durumunu düzenli oku. Sadece odadayken çalışır; değişiklik yoksa arayüze dokunmaz.
    let zamanlayici = Timer::default();
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let uyeler = uyeler.clone();
        let yayin = yayin.clone();
        let depo = depo.clone();
        let ses_uygulanan = ses_uygulanan.clone();
        zamanlayici.start(TimerMode::Repeated, YENILEME, move || {
            let Some(ui) = zayif.upgrade() else { return };
            if ui.get_sayfa() != 2 {
                return;
            }
            let kilit = oturum.lock().expect("kilit");
            let Some(o) = kilit.as_ref() else { return };
            // Odaya yeni gelen kişiye, daha önce ayarladığım sesi uygula.
            {
                let d = depo.borrow();
                let mut uygulanan = ses_uygulanan.borrow_mut();
                for u in o.uyeler() {
                    let id = u.id.to_string();
                    if u.ben || uygulanan.contains(&id) {
                        continue;
                    }
                    if let Some(&y) = d.ayarlar.kisi_sesleri.get(&id) {
                        o.ses_ayarla(&u.id, y);
                    }
                    uygulanan.insert(id);
                }
            }
            let yeni: Vec<Uye> = o
                .uyeler()
                .into_iter()
                .map(|u| Uye {
                    id: u.id.to_string().into(),
                    bas_harf: bas_harf(&u.ad).into(),
                    ad: u.ad.into(),
                    host: u.host,
                    host_olabilir: u.host_olabilir,
                    ben: u.ben,
                    konusuyor: u.konusuyor,
                    ses: u.ses_yuzde as i32,
                    yol: u.yol.into(),
                    yayinda: u.yayin.is_some(),
                    yayin_bilgi: u
                        .yayin
                        .map(|y| format!("{}×{} • {} fps", y.genislik, y.yukseklik, y.fps))
                        .unwrap_or_default()
                        .into(),
                    dosya_alir: u.dosya_alir,
                })
                .collect();
            let durum = durum_metni(o);
            // Mikrofon seviyesi: -60..0 dBFS → 0..1
            let seviye = if o.motor().mikrofon_kapali_mi() {
                0.0
            } else {
                ((20.0 * o.motor().mikrofon_seviyesi().max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0)
            };
            if (ui.get_mik_seviye() - seviye).abs() > 0.02 {
                ui.set_mik_seviye(seviye);
            }
            let yeni_aktarimlar: Vec<Aktarim> = o.aktarimlar().iter().map(aktarim_satiri).collect();
            drop(kilit);

            model_guncelle(&uyeler, yeni);
            model_guncelle(&aktarimlar, yeni_aktarimlar);
            if ui.get_durum_metni() != durum {
                ui.set_durum_metni(durum.into());
            }

            // Yayın sayaçları (saniyede bir).
            let mut y = yayin.lock().expect("kilit");
            if let Some(d) = y.as_mut() {
                let s = d.goruntu.sayaclar();
                if s.kaynak_kapandi {
                    drop(y);
                    yayini_durdur(&yayin);
                    ui.set_yayinda(false);
                    bildirim_ekle(&ui, "Paylaşılan pencere kapandı, yayın durdu".into());
                } else if d.son_olcum.elapsed() >= Duration::from_secs(1) {
                    let sn = d.son_olcum.elapsed().as_secs_f64();
                    let mbit = (s.bayt - d.son_bayt) as f64 * 8.0 / sn / 1e6;
                    let fps = (s.kodlanan - d.son_kare) as f64 / sn;
                    let izleyici = d.verici.lock().expect("kilit").as_ref().map(|v| v.izleyici_sayisi()).unwrap_or(0);
                    let b = &d.goruntu.bilgi;
                    let metin = format!(
                        "{}×{} • {:.0}/{} fps • {:.1} Mbit/sn • {} izleyici • {}",
                        b.genislik, b.yukseklik, fps, b.fps, mbit, izleyici, b.kodlayici
                    );
                    d.son_olcum = Instant::now();
                    d.son_bayt = s.bayt;
                    d.son_kare = s.kodlanan;
                    ui.set_yayin_durumu(metin.into());
                }
            }
        });
    }

    // Bekleyen ayar değişikliklerini saniyede en fazla bir kez diske yaz.
    let kaydedici = Timer::default();
    {
        let depo = depo.clone();
        let kaydet_bekliyor = kaydet_bekliyor.clone();
        kaydedici.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            if kaydet_bekliyor.replace(false) {
                depo.borrow().kaydet();
            }
        });
    }

    let _test_kancalari = gelistirici::kur(&ui);

    ui.run()?;

    // Pencere kapandı: ayarları yaz, yayını bitir, odadan düzgünce ayrıl.
    if kaydet_bekliyor.get() {
        depo.borrow().kaydet();
    }
    yayini_durdur(&yayin);
    if let Some(i) = izleme.lock().expect("kilit").take() {
        (i.kapat)();
    }
    if let Some(o) = oturum.lock().expect("kilit").take() {
        rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(2), o.ayril()).await;
        });
    }
    Ok(())
}

fn kaynaklari_yenile(ui: &AnaPencere, k: &mut Kaynaklar, ekranlar_da: bool) {
    if ekranlar_da {
        k.ekranlar = yakalama::ekranlar();
        let adlar: Vec<SharedString> = k.ekranlar.iter().map(|e| e.ad.clone().into()).collect();
        ui.set_ekranlar(ModelRc::from(Rc::new(VecModel::from(adlar))));
        if ui.get_secili_ekran() as usize >= k.ekranlar.len() {
            ui.set_secili_ekran(0);
        }
    }
    k.pencereler = yakalama::pencereler();
    let adlar: Vec<SharedString> = k.pencereler.iter().map(|e| e.ad.clone().into()).collect();
    ui.set_pencereler(ModelRc::from(Rc::new(VecModel::from(adlar))));
    if ui.get_secili_pencere() as usize >= k.pencereler.len() {
        ui.set_secili_pencere(0);
    }
}

/// (Ayrı iş parçacığında) yakalama + kodlayıcıyı açar ve yayını odaya duyurur.
fn yayin_baslat(
    ayar: YayinAyari,
    kaynak_adi: String,
    zayif: slint::Weak<AnaPencere>,
    oturum: OturumYuvasi,
    yayin: YayinYuvasi,
) {
    yayini_durdur(&yayin);
    let verici: Arc<Mutex<Option<YayinVerici>>> = Arc::new(Mutex::new(None));
    let v = verici.clone();
    let sonuc = Yayin::baslat(
        ayar,
        Box::new(move |k| {
            if let Some(v) = &*v.lock().expect("kilit") {
                v.kare_gonder(k.veri, k.anahtar, k.zaman_us);
            }
        }),
    );
    let g = match sonuc {
        Ok(g) => g,
        Err(e) => {
            let m = format!("Yayın başlatılamadı: {e:#}");
            let _ = zayif.upgrade_in_event_loop(move |ui| {
                ui.set_yayin_durumu("".into());
                bildirim_ekle(&ui, m);
            });
            return;
        }
    };
    let b = g.bilgi.clone();
    let Some(v) = oturum
        .lock()
        .expect("kilit")
        .as_ref()
        .map(|o| o.yayin_baslat(YayinOzeti { genislik: b.genislik, yukseklik: b.yukseklik, fps: b.fps }))
    else {
        g.durdur();
        return;
    };
    let tetik = g.anahtar_kare_tetigi();
    v.anahtar_kare_tetigi(move || tetik());
    *verici.lock().expect("kilit") = Some(v);
    *yayin.lock().expect("kilit") = Some(YayinDurumu {
        goruntu: g,
        verici,
        son_olcum: Instant::now(),
        son_bayt: 0,
        son_kare: 0,
    });
    let m = format!(
        "🖥 Yayın başladı: {} — {}×{} @ {} fps ({})",
        kaynak_adi.split(" — ").next().unwrap_or(&kaynak_adi),
        b.genislik,
        b.yukseklik,
        b.fps,
        if b.donanim { "donanım kodlayıcı" } else { "yazılım kodlayıcı" }
    );
    let _ = zayif.upgrade_in_event_loop(move |ui| {
        ui.set_yayinda(true);
        ui.set_yayin_durumu(format!("{}×{} • {} fps • başlıyor", b.genislik, b.yukseklik, b.fps).into());
        bildirim_ekle(&ui, m);
    });
}

fn yayini_durdur(yayin: &YayinYuvasi) {
    if let Some(d) = yayin.lock().expect("kilit").take() {
        // Önce yakalamayı durdur, sonra duyuruyu kaldır (verici bırakılınca yayın biter).
        d.goruntu.durdur();
        d.verici.lock().expect("kilit").take();
    }
}

fn izlemeyi_birak(ui: &AnaPencere, izleme: &IzlemeYuvasi) {
    if let Some(i) = izleme.lock().expect("kilit").take() {
        (i.kapat)();
    }
    ui.set_izlenen_id("".into());
    ui.set_izlenen_kare(Image::default());
}

/// (Ayrı iş parçacığında) gelen kareleri çözer ve en sonuncusunu arayüze verir.
/// Arayüz yetişemezse aradaki kareler gösterilmeden atlanır (gecikme birikmez).
fn izleme_dongusu(
    mut alici: cekirdek::yayin::YayinAlici,
    id: SharedString,
    nesil: u64,
    zayif: slint::Weak<AnaPencere>,
    izleme: IzlemeYuvasi,
) {
    let mut cozucu = match Cozucu::yeni() {
        Ok(c) => c,
        Err(e) => {
            tracing_hata(&zayif, format!("Çözücü açılamadı: {e:#}"));
            return;
        }
    };
    let son: Arc<Mutex<Option<SharedPixelBuffer<Rgb8Pixel>>>> = Arc::new(Mutex::new(None));
    let mut rgb = Vec::new();
    let (mut kare, mut bayt) = (0u64, 0u64);
    let mut olcum = Instant::now();
    let mut boyut = (0, 0);
    while let Some(k) = alici.sonraki_bekle() {
        kare += 1;
        bayt += k.veri.len() as u64;
        match cozucu.coz(&k.veri, &mut rgb) {
            Ok(Some((w, h))) => {
                boyut = (w, h);
                let tampon = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(&rgb, w, h);
                let bostu = son.lock().expect("kilit").replace(tampon).is_none();
                if bostu {
                    let son = son.clone();
                    let id = id.clone();
                    let _ = zayif.upgrade_in_event_loop(move |ui| {
                        if let Some(t) = son.lock().expect("kilit").take() {
                            if ui.get_izlenen_id() == id {
                                ui.set_izlenen_kare(Image::from_rgb8(t));
                            }
                        }
                    });
                }
            }
            Ok(None) => {}
            Err(_) => alici.anahtar_iste(),
        }
        if olcum.elapsed() >= Duration::from_secs(1) {
            let sn = olcum.elapsed().as_secs_f64();
            let bilgi = format!(
                "{}×{} • {:.0} fps • {:.1} Mbit/sn",
                boyut.0,
                boyut.1,
                kare as f64 / sn,
                bayt as f64 * 8.0 / sn / 1e6
            );
            (kare, bayt, olcum) = (0, 0, Instant::now());
            let id = id.clone();
            let _ = zayif.upgrade_in_event_loop(move |ui| {
                if ui.get_izlenen_id() == id {
                    ui.set_izleme_bilgi(bilgi.into());
                }
            });
        }
    }
    // Yayın bitti (ya da izlemeyi bıraktık).
    let hala_bu = izleme.lock().expect("kilit").as_ref().is_some_and(|i| i.nesil == nesil);
    if hala_bu {
        izleme.lock().expect("kilit").take();
        let _ = zayif.upgrade_in_event_loop(move |ui| {
            if ui.get_izlenen_id() == id {
                ui.set_izlenen_id("".into());
                ui.set_izlenen_kare(Image::default());
                bildirim_ekle(&ui, "Yayın sona erdi".into());
            }
        });
    }
}

fn tracing_hata(zayif: &slint::Weak<AnaPencere>, m: String) {
    let _ = zayif.upgrade_in_event_loop(move |ui| bildirim_ekle(&ui, m));
}

fn bas_harf(ad: &str) -> String {
    ad.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into())
}

fn durum_metni(o: &OdaOturumu) -> String {
    let kisi = o.uyeler().len();
    let dagitim = match o.dagitim() {
        Dagitim::Dogrudan => "herkes doğrudan bağlı",
        Dagitim::HostUzerinden => "ses host üzerinden",
    };
    let ping = if o.host_mu() {
        "host sensin".to_string()
    } else {
        o.host_rtt()
            .map(|r| format!("host ping {:.0} ms", r.as_secs_f64() * 1000.0))
            .unwrap_or_else(|| "ping ölçülüyor".into())
    };
    format!("{kisi} kişi • {dagitim} • {ping}")
}

fn islem_ayari_oku(ui: &AnaPencere) -> IslemAyari {
    IslemAyari {
        yanki_giderme: ui.get_yanki_giderme(),
        otomatik_kazanc: ui.get_otomatik_kazanc(),
        gurultu: GurultuSeviyesi::addan(&ui.get_gurultu()).unwrap_or(GurultuSeviyesi::Guclu),
    }
}

fn aktarim_satiri(a: &AktarimGorunum) -> Aktarim {
    let gelen = a.yon == Yon::Gelen;
    let boyut = boyut_yaz(a.boyut);
    let (alt, asama) = match &a.durum {
        AktarimDurumu::Hazirlaniyor => (format!("{} • hazırlanıyor (özet hesaplanıyor)", boyut), 0),
        AktarimDurumu::OnayBekliyor if gelen => (format!("{} gönderiyor • {}", a.karsi_ad, boyut), 0),
        AktarimDurumu::OnayBekliyor => (format!("{} onayı bekleniyor • {}", a.karsi_ad, boyut), 0),
        AktarimDurumu::Aktariliyor => {
            let kalan = if a.hiz > 1.0 { (a.boyut.saturating_sub(a.aktarilan)) as f64 / a.hiz } else { 0.0 };
            let sure = if kalan >= 60.0 {
                format!("~{:.0} dk", kalan / 60.0)
            } else {
                format!("~{:.0} sn", kalan)
            };
            (
                format!(
                    "{} • {} / {} • {}/sn • {}",
                    if gelen { format!("{} → sen", a.karsi_ad) } else { format!("sen → {}", a.karsi_ad) },
                    boyut_yaz(a.aktarilan),
                    boyut,
                    boyut_yaz(a.hiz as u64),
                    sure
                ),
                1,
            )
        }
        AktarimDurumu::Dogrulaniyor => (format!("{} • doğrulanıyor...", boyut), 1),
        AktarimDurumu::Tamam(_) if gelen => (format!("Alındı ve doğrulandı • {} • {}", boyut, a.karsi_ad), 2),
        AktarimDurumu::Tamam(_) => (format!("{} aldı • {}", a.karsi_ad, boyut), 2),
        AktarimDurumu::Reddedildi(n) => (format!("Reddedildi ({n})"), 3),
        AktarimDurumu::Hata(m) => (format!("Hata: {m}"), 3),
        AktarimDurumu::Iptal => ("İptal edildi".into(), 3),
    };
    Aktarim {
        id: a.id.to_string().into(),
        gelen,
        baslik: a.dosya_adi.clone().into(),
        alt: alt.into(),
        oran: if a.boyut == 0 { 1.0 } else { (a.aktarilan as f64 / a.boyut as f64) as f32 },
        asama,
        uyari: gelen && a.calistirilabilir,
    }
}

/// Dosyayı Gezgin'de seçili olarak gösterir (açmaz).
fn klasorde_goster(yol: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", yol.display())).spawn();
    }
    #[cfg(not(windows))]
    let _ = yol;
}

/// Sadece değişen satırları güncelle (açık sağ tık menüsü ve animasyonlar bozulmasın).
fn model_guncelle<T: Clone + PartialEq + 'static>(model: &VecModel<T>, yeni: Vec<T>) {
    if model.row_count() != yeni.len() {
        model.set_vec(yeni);
        return;
    }
    for (i, u) in yeni.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&u) {
            model.set_row_data(i, u);
        }
    }
}

/// Geliştirme/test kancaları. Sadece ortam değişkeni verilirse çalışır:
/// - `SES_YAYIN_OTOMATIK="ad|sifre|takma ad"`: alanları doldurup otomatik katılır.
/// - `SES_YAYIN_GORUNTU=<klasör>`: giriş ve oda ekranlarının görüntüsünü BMP olarak kaydeder.
mod gelistirici {
    use super::*;

    pub fn kur(ui: &AnaPencere) -> Vec<Timer> {
        let mut zamanlayicilar = Vec::new();

        // "kayitli": alanlara dokunmadan (kayıtlı ayarlarla) katılır.
        if let Ok(deger) = std::env::var("SES_YAYIN_OTOMATIK") {
            let parca: Vec<&str> = deger.splitn(3, '|').collect();
            let kayitli = deger == "kayitli";
            if kayitli || parca.len() == 3 {
                if let [ad, sifre, takma] = parca.as_slice() {
                    ui.set_sunucu_adi((*ad).into());
                    ui.set_sifre((*sifre).into());
                    ui.set_takma_ad((*takma).into());
                }
                let zayif = ui.as_weak();
                let t = Timer::default();
                t.start(TimerMode::SingleShot, Duration::from_millis(2500), move || {
                    if let Some(ui) = zayif.upgrade() {
                        ui.invoke_katil();
                    }
                });
                zamanlayicilar.push(t);
            }
        }

        // SES_YAYIN_OTOMATIK_YAYIN=1: odaya girince paylaşım panelini açıp 1. ekranı paylaşır.
        // ("panel" verilirse sadece paneli açar.)
        if let Ok(deger) = std::env::var("SES_YAYIN_OTOMATIK_YAYIN") {
            let sadece_panel = deger == "panel";
            let zayif = ui.as_weak();
            let mut adim = 0u32;
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
                let Some(ui) = zayif.upgrade() else { return };
                if ui.get_sayfa() != 2 {
                    return;
                }
                adim += 1;
                if adim == 2 {
                    ui.set_paylasim_acik(true);
                    ui.invoke_paylasim_ac();
                }
                if adim == 4 && !sadece_panel {
                    ui.invoke_yayin_baslat();
                }
            });
            zamanlayicilar.push(t);
        }

        // SES_YAYIN_OTOMATIK_IZLE=1: odada yayın açan biri olunca izlemeye başlar.
        if std::env::var("SES_YAYIN_OTOMATIK_IZLE").is_ok() {
            let zayif = ui.as_weak();
            let mut basladi = false;
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
                let Some(ui) = zayif.upgrade() else { return };
                if basladi || ui.get_sayfa() != 2 {
                    return;
                }
                let uyeler = ui.get_uyeler();
                if let Some(u) = uyeler.iter().find(|u| u.yayinda && !u.ben) {
                    basladi = true;
                    ui.invoke_izle(u.id.clone());
                }
            });
            zamanlayicilar.push(t);
        }

        // SES_YAYIN_TEST_SES=<yüzde>: odadaki ilk diğer kişinin sesini bir kez bu değere ayarlar.
        // SES_YAYIN_DURUM_DOSYASI=<dosya>: 2 sn'de bir üye listesini (ad, ses, kimlik) yazar.
        if let Some(y) = std::env::var("SES_YAYIN_TEST_SES").ok().and_then(|s| s.parse::<i32>().ok()) {
            let zayif = ui.as_weak();
            let mut yapildi = false;
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
                let Some(ui) = zayif.upgrade() else { return };
                if yapildi || ui.get_sayfa() != 2 {
                    return;
                }
                if let Some(u) = ui.get_uyeler().iter().find(|u| !u.ben) {
                    yapildi = true;
                    ui.invoke_ses_ayarla(u.id.clone(), y);
                }
            });
            zamanlayicilar.push(t);
        }
        if let Some(dosya) = std::env::var_os("SES_YAYIN_DURUM_DOSYASI") {
            let zayif = ui.as_weak();
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(2000), move || {
                let Some(ui) = zayif.upgrade() else { return };
                let satirlar: String = ui
                    .get_uyeler()
                    .iter()
                    .map(|u| format!("{} ses={} ben={} id={}\n", u.ad, u.ses, u.ben, u.id))
                    .collect();
                let _ = std::fs::write(&dosya, satirlar);
            });
            zamanlayicilar.push(t);
        }

        // SES_YAYIN_DOSYA_ALIMI=1: dosya alımı açık başlar.
        // SES_YAYIN_OTOMATIK_GONDER=1: alımı açık ilk kişiye SES_YAYIN_TEST_DOSYA'yı gönderir.
        // SES_YAYIN_OTOMATIK_KABUL=<sn>: gelen teklifi bu kadar bekledikten sonra kabul eder.
        if std::env::var("SES_YAYIN_DOSYA_ALIMI").is_ok() {
            ui.set_dosya_alimi(true);
        }
        if std::env::var("SES_YAYIN_OTOMATIK_GONDER").is_ok() {
            let zayif = ui.as_weak();
            let mut gonderildi = false;
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(1000), move || {
                let Some(ui) = zayif.upgrade() else { return };
                if gonderildi || ui.get_sayfa() != 2 {
                    return;
                }
                if let Some(u) = ui.get_uyeler().iter().find(|u| u.dosya_alir && !u.ben) {
                    gonderildi = true;
                    ui.invoke_dosya_gonder(u.id.clone());
                }
            });
            zamanlayicilar.push(t);
        }
        if let Some(sn) = std::env::var("SES_YAYIN_OTOMATIK_KABUL").ok().and_then(|s| s.parse::<u32>().ok()) {
            let zayif = ui.as_weak();
            let mut gordu = 0u32;
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(500), move || {
                let Some(ui) = zayif.upgrade() else { return };
                let bekleyen = ui.get_aktarimlar().iter().find(|a| a.gelen && a.asama == 0);
                match bekleyen {
                    Some(a) => {
                        gordu += 1;
                        if gordu >= sn * 2 {
                            gordu = 0;
                            ui.invoke_aktarim_karar(a.id.clone(), true);
                        }
                    }
                    None => gordu = 0,
                }
            });
            zamanlayicilar.push(t);
        }

        if let Ok(klasor) = std::env::var("SES_YAYIN_GORUNTU") {
            let klasor = std::path::PathBuf::from(klasor);
            let zayif = ui.as_weak();
            let mut giris_alindi = false;
            let mut oda_sayac = 0u32;
            let t = Timer::default();
            t.start(TimerMode::Repeated, Duration::from_millis(500), move || {
                let Some(ui) = zayif.upgrade() else { return };
                if !giris_alindi && ui.get_sayfa() == 0 {
                    giris_alindi = kaydet(&ui, &klasor.join("giris.bmp"));
                }
                if ui.get_sayfa() == 2 {
                    oda_sayac += 1;
                    // İlk görüntü liste otursun diye 6 sn sonra; sonra her 5 sn'de bir güncellenir.
                    if oda_sayac >= 12 && oda_sayac % 10 == 2 {
                        kaydet(&ui, &klasor.join("oda.bmp"));
                        kaydet(&ui, &klasor.join(format!("oda-{:02}.bmp", oda_sayac / 10)));
                    }
                }
            });
            zamanlayicilar.push(t);
        }
        zamanlayicilar
    }

    fn kaydet(ui: &AnaPencere, yol: &std::path::Path) -> bool {
        let Ok(goruntu) = ui.window().take_snapshot() else { return false };
        let (g, y) = (goruntu.width(), goruntu.height());
        let rgba = goruntu.as_bytes();
        // 32 bit BMP (alttan üste satırlar, BGRA).
        let veri_boyutu = (g * y * 4) as usize;
        let mut b = Vec::with_capacity(54 + veri_boyutu);
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&((54 + veri_boyutu) as u32).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(g as i32).to_le_bytes());
        b.extend_from_slice(&(y as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for satir in (0..y as usize).rev() {
            for p in rgba[satir * g as usize * 4..(satir + 1) * g as usize * 4].chunks_exact(4) {
                b.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        std::fs::write(yol, b).is_ok()
    }
}

fn bildirimleri_temizle(ui: &AnaPencere) {
    let m = ui.get_bildirimler();
    if let Some(vm) = m.as_any().downcast_ref::<VecModel<SharedString>>() {
        vm.set_vec(Vec::new());
    }
}

fn bildirim_ekle(ui: &AnaPencere, metin: String) {
    let m = ui.get_bildirimler();
    if let Some(vm) = m.as_any().downcast_ref::<VecModel<SharedString>>() {
        vm.push(metin.into());
        while vm.row_count() > MAKS_BILDIRIM {
            vm.remove(0);
        }
    }
}
