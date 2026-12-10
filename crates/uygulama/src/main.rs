// Sürüm derlemesinde arka planda konsol penceresi açılmasın.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cekirdek::oturum::{Dagitim, KatilmaAyari, OdaOlayi, OdaOturumu};
use cekirdek::sifre_uret;
use slint::{Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

slint::include_modules!();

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

    // Katıl
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let rt = rt.handle().clone();
        ui.on_katil(move || {
            let Some(ui) = zayif.upgrade() else { return };
            ui.set_hata("".into());
            ui.set_sayfa(1);
            let takma_ad = ui.get_takma_ad().trim().to_string();
            ui.set_ben_harf(bas_harf(&takma_ad).into());
            let ayar = KatilmaAyari {
                ad: ui.get_sunucu_adi().to_string(),
                sifre: ui.get_sifre().trim().to_string(),
                takma_ad,
                host_olabilir: ui.get_host_olabilir(),
                ses_aygitlari: true,
            };
            let zayif = zayif.clone();
            let oturum = oturum.clone();
            let rt2 = rt.clone();
            rt.spawn(async move {
                match OdaOturumu::katil(ayar).await {
                    Ok(o) => {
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
        ui.on_host_olabilir_degistir(move |olabilir| {
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.host_olabilir_ayarla(olabilir);
            }
        });
    }

    // Sağ tık → ses %0-500
    {
        let oturum = oturum.clone();
        ui.on_ses_ayarla(move |id, yuzde| {
            let Ok(id) = id.parse::<iroh::EndpointId>() else { return };
            if let Some(o) = oturum.lock().expect("kilit").as_ref() {
                o.ses_ayarla(&id, yuzde.clamp(0, 500) as u16);
            }
        });
    }

    // Ayrıl
    {
        let zayif = ui.as_weak();
        let oturum = oturum.clone();
        let rt = rt.handle().clone();
        let uyeler = uyeler.clone();
        ui.on_ayril(move || {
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
        zamanlayici.start(TimerMode::Repeated, YENILEME, move || {
            let Some(ui) = zayif.upgrade() else { return };
            if ui.get_sayfa() != 2 {
                return;
            }
            let kilit = oturum.lock().expect("kilit");
            let Some(o) = kilit.as_ref() else { return };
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
                })
                .collect();
            let durum = durum_metni(o);
            drop(kilit);

            model_guncelle(&uyeler, yeni);
            if ui.get_durum_metni() != durum {
                ui.set_durum_metni(durum.into());
            }
        });
    }

    let _test_kancalari = gelistirici::kur(&ui);

    ui.run()?;

    // Pencere kapandı: odadan düzgünce ayrıl.
    if let Some(o) = oturum.lock().expect("kilit").take() {
        rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(2), o.ayril()).await;
        });
    }
    Ok(())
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

/// Sadece değişen satırları güncelle (açık sağ tık menüsü ve animasyonlar bozulmasın).
fn model_guncelle(model: &VecModel<Uye>, yeni: Vec<Uye>) {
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

        if let Ok(deger) = std::env::var("SES_YAYIN_OTOMATIK") {
            let parca: Vec<&str> = deger.splitn(3, '|').collect();
            if let [ad, sifre, takma] = parca.as_slice() {
                ui.set_sunucu_adi((*ad).into());
                ui.set_sifre((*sifre).into());
                ui.set_takma_ad((*takma).into());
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
