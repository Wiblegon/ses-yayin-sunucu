//! Ses cihazları (Windows'ta WASAPI): mikrofon ve hoparlör akışlarını motora bağlar.
//!
//! Akışlar ayrı bir iş parçacığında yaşar; `SesAygitlari` düşürülünce kapanır.

use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};

use super::{ORNEKLEME, SesMotoru};

pub struct SesAygitlari {
    durdur: Option<mpsc::Sender<()>>,
    is_parcacigi: Option<thread::JoinHandle<()>>,
    pub mikrofon_adi: String,
    pub hoparlor_adi: String,
}

impl Drop for SesAygitlari {
    fn drop(&mut self) {
        drop(self.durdur.take());
        if let Some(t) = self.is_parcacigi.take() {
            let _ = t.join();
        }
    }
}

/// Varsayılan mikrofon ve hoparlörü açar.
pub fn baslat(motor: SesMotoru) -> Result<SesAygitlari> {
    let (durdur_tx, durdur_rx) = mpsc::channel::<()>();
    let (hazir_tx, hazir_rx) = mpsc::channel::<Result<(String, String)>>();

    let is_parcacigi = thread::Builder::new()
        .name("ses-aygitlari".into())
        .spawn(move || {
            let akislar = akislari_ac(motor);
            match akislar {
                Ok((girdi, cikti, mik, hop)) => {
                    let _ = hazir_tx.send(Ok((mik, hop)));
                    // Durdurma sinyali gelene (ya da gönderici düşene) kadar akışları canlı tut.
                    let _ = durdur_rx.recv();
                    drop(girdi);
                    drop(cikti);
                }
                Err(e) => {
                    let _ = hazir_tx.send(Err(e));
                }
            }
        })
        .context("ses iş parçacığı başlatılamadı")?;

    let (mikrofon_adi, hoparlor_adi) = hazir_rx
        .recv()
        .map_err(|_| anyhow!("ses iş parçacığı beklenmedik şekilde kapandı"))??;
    Ok(SesAygitlari {
        durdur: Some(durdur_tx),
        is_parcacigi: Some(is_parcacigi),
        mikrofon_adi,
        hoparlor_adi,
    })
}

fn aygit_adi(d: &cpal::Device) -> String {
    d.description()
        .map(|a| a.name().to_string())
        .unwrap_or_else(|_| "bilinmeyen".into())
}

fn akislari_ac(motor: SesMotoru) -> Result<(cpal::Stream, cpal::Stream, String, String)> {
    let host = cpal::default_host();
    let mik = host.default_input_device().context("mikrofon bulunamadı")?;
    let hop = host.default_output_device().context("hoparlör bulunamadı")?;

    let girdi = mikrofon_akisi(&mik, motor.clone())?;
    let cikti = hoparlor_akisi(&hop, motor)?;
    girdi.play().context("mikrofon başlatılamadı")?;
    cikti.play().context("hoparlör başlatılamadı")?;
    Ok((girdi, cikti, aygit_adi(&mik), aygit_adi(&hop)))
}

fn mikrofon_akisi(aygit: &cpal::Device, motor: SesMotoru) -> Result<cpal::Stream> {
    // WASAPI yakalamada sadece cihazın kendi biçimi çalışır; 48 kHz değilse dönüştürürüz.
    let ayar = aygit.default_input_config().context("mikrofon ayarı okunamadı")?;
    let bicim = ayar.sample_format();
    let config: StreamConfig = ayar.into();
    match bicim {
        SampleFormat::F32 => mikrofon_akisi_t::<f32>(aygit, config, motor),
        SampleFormat::I16 => mikrofon_akisi_t::<i16>(aygit, config, motor),
        SampleFormat::I32 => mikrofon_akisi_t::<i32>(aygit, config, motor),
        SampleFormat::U16 => mikrofon_akisi_t::<u16>(aygit, config, motor),
        b => bail!("desteklenmeyen mikrofon biçimi: {b}"),
    }
}

fn mikrofon_akisi_t<T>(aygit: &cpal::Device, config: StreamConfig, motor: SesMotoru) -> Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let kanal = config.channels as usize;
    let mut cevirici = Yeniornekleyici::yeni(config.sample_rate, ORNEKLEME);
    let mut mono = Vec::with_capacity(4096);
    let mut cikis = Vec::with_capacity(4096);

    aygit
        .build_input_stream(
            config,
            move |veri: &[T], _: &cpal::InputCallbackInfo| {
                mono.clear();
                // Kanalları ortalayarak monoya indir.
                for kare in veri.chunks_exact(kanal) {
                    let toplam: f32 = kare.iter().map(|s| s.to_sample::<f32>()).sum();
                    mono.push(toplam / kanal as f32);
                }
                cikis.clear();
                cevirici.isle(&mono, &mut cikis);
                motor.girdi_isle(&cikis);
            },
            |e| eprintln!("mikrofon hatası: {e}"),
            None,
        )
        .context("mikrofon akışı açılamadı")
}

fn hoparlor_akisi(aygit: &cpal::Device, motor: SesMotoru) -> Result<cpal::Stream> {
    // Çıkışta WASAPI biçim dönüştürmeyi kendisi yapıyor: doğrudan 48 kHz f32 istiyoruz.
    let varsayilan = aygit.default_output_config().context("hoparlör ayarı okunamadı")?;
    let config = StreamConfig {
        channels: varsayilan.channels(),
        sample_rate: ORNEKLEME,
        buffer_size: cpal::BufferSize::Default,
    };
    let kanal = config.channels as usize;
    let mut mono = Vec::with_capacity(4096);

    aygit
        .build_output_stream(
            config,
            move |veri: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let kare_sayisi = veri.len() / kanal;
                mono.resize(kare_sayisi, 0.0);
                motor.cikti_doldur(&mut mono);
                for (kare, &s) in veri.chunks_exact_mut(kanal).zip(mono.iter()) {
                    kare.fill(s);
                }
            },
            |e| eprintln!("hoparlör hatası: {e}"),
            None,
        )
        .context("hoparlör akışı açılamadı")
}

/// Basit doğrusal yeniden örnekleyici (ör. 44.1 kHz → 48 kHz). Konuşma için yeterli.
struct Yeniornekleyici {
    oran: f64,
    konum: f64,
    onceki: f32,
}

impl Yeniornekleyici {
    fn yeni(giris: u32, cikis: u32) -> Self {
        Self { oran: giris as f64 / cikis as f64, konum: 0.0, onceki: 0.0 }
    }

    fn isle(&mut self, giris: &[f32], cikis: &mut Vec<f32>) {
        if (self.oran - 1.0).abs() < f64::EPSILON {
            cikis.extend_from_slice(giris);
            return;
        }
        // konum: önceki bloğun son örneğine göre (-1 = önceki, 0.. = bu blok) kesirli okuma noktası.
        while self.konum < giris.len() as f64 {
            let i = self.konum.floor();
            let kesir = (self.konum - i) as f32;
            let i = i as isize;
            let a = if i - 1 < 0 { self.onceki } else { giris[(i - 1) as usize] };
            let b = giris[i as usize];
            cikis.push(a + (b - a) * kesir);
            self.konum += self.oran;
        }
        self.konum -= giris.len() as f64;
        if let Some(&son) = giris.last() {
            self.onceki = son;
        }
    }
}

#[cfg(test)]
mod testler {
    use super::Yeniornekleyici;

    #[test]
    fn yeniornekleme_orani_dogru() {
        let mut y = Yeniornekleyici::yeni(44_100, 48_000);
        let mut cikis = Vec::new();
        for _ in 0..100 {
            y.isle(&[0.5; 441], &mut cikis);
        }
        // 44100 örnek → ~48000 örnek
        assert!((cikis.len() as i64 - 48_000).abs() <= 2, "{}", cikis.len());
    }
}
