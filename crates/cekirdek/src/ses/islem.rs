//! Mikrofon sesi temizleme: yankı giderme, gürültü bastırma, otomatik kazanç.
//!
//! - WebRTC ses işleme (sonora, saf Rust): yüksek geçiren süzgeç + AEC3 yankı giderme +
//!   durağan gürültü bastırma (fan, uğultu) + AGC2 (sesi kısık mikrofonu yükseltir).
//! - "Güçlü" gürültü bastırma: RNNoise (nnnoiseless, küçük sinir ağı). Klavye tıkırtısı,
//!   kağıt hışırtısı gibi ani gürültülerde WebRTC'den çok daha iyidir.
//!
//! Yankı giderme için hoparlöre giden ses (`uzak`) referans olarak verilir; mikrofon sesinden
//! (`yakin`) o sesin odadan geri dönen kısmı çıkarılır. Kulaklıkta yankı yoktur, AEC3 bunu
//! kendisi fark edip neredeyse hiç müdahale etmez.
//!
//! Her çağrı tam bir 10 ms çerçeve (480 örnek, 48 kHz mono) işler.

use serde::{Deserialize, Serialize};
use sonora::config::{
    AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter, NoiseSuppression, NoiseSuppressionLevel,
};
use sonora::{AudioProcessing, Config, StreamConfig};

use super::CERCEVE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GurultuSeviyesi {
    Kapali,
    /// WebRTC, ~6 dB
    Dusuk,
    /// WebRTC, ~12 dB
    Orta,
    /// WebRTC, ~18 dB
    Yuksek,
    /// RNNoise (yapay zekâ): ani gürültüler de dahil
    Guclu,
}

impl GurultuSeviyesi {
    pub const HEPSI: [Self; 5] = [Self::Kapali, Self::Dusuk, Self::Orta, Self::Yuksek, Self::Guclu];

    pub fn ad(self) -> &'static str {
        match self {
            Self::Kapali => "Kapalı",
            Self::Dusuk => "Düşük",
            Self::Orta => "Orta",
            Self::Yuksek => "Yüksek",
            Self::Guclu => "Güçlü (yapay zekâ)",
        }
    }

    pub fn addan(ad: &str) -> Option<Self> {
        Self::HEPSI.into_iter().find(|s| s.ad() == ad)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IslemAyari {
    pub yanki_giderme: bool,
    pub gurultu: GurultuSeviyesi,
    pub otomatik_kazanc: bool,
}

impl Default for IslemAyari {
    fn default() -> Self {
        Self { yanki_giderme: true, gurultu: GurultuSeviyesi::Guclu, otomatik_kazanc: true }
    }
}

impl IslemAyari {
    /// Hiçbir işlem yok.
    pub const KAPALI: Self = Self { yanki_giderme: false, gurultu: GurultuSeviyesi::Kapali, otomatik_kazanc: false };
}

pub struct SesIslemci {
    ayar: IslemAyari,
    apm: Option<AudioProcessing>,
    rnn: Option<Box<nnnoiseless::DenoiseState<'static>>>,
    gecici: [f32; CERCEVE],
}

impl SesIslemci {
    pub fn yeni(ayar: IslemAyari) -> Self {
        let mut s = Self { ayar, apm: None, rnn: None, gecici: [0.0; CERCEVE] };
        s.kur();
        s
    }

    pub fn ayar(&self) -> IslemAyari {
        self.ayar
    }

    pub fn ayarla(&mut self, ayar: IslemAyari) {
        if ayar != self.ayar {
            self.ayar = ayar;
            self.kur();
        }
    }

    fn kur(&mut self) {
        let a = self.ayar;
        let webrtc_ns = match a.gurultu {
            GurultuSeviyesi::Dusuk => Some(NoiseSuppressionLevel::Low),
            GurultuSeviyesi::Orta => Some(NoiseSuppressionLevel::Moderate),
            GurultuSeviyesi::Yuksek => Some(NoiseSuppressionLevel::High),
            GurultuSeviyesi::Kapali | GurultuSeviyesi::Guclu => None,
        };
        self.apm = if a.yanki_giderme || webrtc_ns.is_some() || a.otomatik_kazanc {
            let config = Config {
                high_pass_filter: Some(HighPassFilter::default()),
                echo_canceller: a.yanki_giderme.then(EchoCanceller::default),
                noise_suppression: webrtc_ns.map(|level| NoiseSuppression { level, ..Default::default() }),
                gain_controller2: a.otomatik_kazanc.then(|| GainController2 {
                    // İşletim sisteminin mikrofon seviyesine dokunma; sadece sayısal kazanç.
                    input_volume_controller: false,
                    adaptive_digital: Some(AdaptiveDigital { max_gain_db: 30.0, ..Default::default() }),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let akis = StreamConfig::new(48_000, 1);
            Some(AudioProcessing::builder().config(config).capture_config(akis).render_config(akis).build())
        } else {
            None
        };
        self.rnn = (a.gurultu == GurultuSeviyesi::Guclu).then(nnnoiseless::DenoiseState::new);
    }

    /// Hoparlörden çalınan çerçeve (yankı referansı).
    pub fn uzak(&mut self, cerceve: &[f32; CERCEVE]) {
        if !self.ayar.yanki_giderme {
            return;
        }
        if let Some(apm) = self.apm.as_mut() {
            let _ = apm.process_render_f32(&[cerceve], &mut [&mut self.gecici]);
        }
    }

    /// Mikrofon çerçevesini yerinde temizler.
    pub fn yakin(&mut self, cerceve: &mut [f32; CERCEVE]) {
        if let Some(apm) = self.apm.as_mut() {
            if apm.process_capture_f32(&[&cerceve[..]], &mut [&mut self.gecici]).is_ok() {
                cerceve.copy_from_slice(&self.gecici);
            }
        }
        if let Some(rnn) = self.rnn.as_mut() {
            // RNNoise 16 bit tamsayı ölçeğinde çalışır.
            for (g, x) in self.gecici.iter_mut().zip(cerceve.iter()) {
                *g = x * 32768.0;
            }
            rnn.process_frame(cerceve, &self.gecici);
            for x in cerceve.iter_mut() {
                *x = (*x / 32768.0).clamp(-1.0, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod testler {
    use super::*;

    fn enerji(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32
    }

    /// Uzak taraftaki ses mikrofona gecikmeli ve kısılmış dönüyor (hoparlör yankısı);
    /// yakın tarafta kimse konuşmuyor. Yakınsadıktan sonra yankı en az 20 dB azalmalı.
    #[test]
    fn yanki_azalir() {
        let mut isl = SesIslemci::yeni(IslemAyari {
            yanki_giderme: true,
            gurultu: GurultuSeviyesi::Kapali,
            otomatik_kazanc: false,
        });
        let mut rastgele: u32 = 12345;
        let mut gurultu = || {
            rastgele ^= rastgele << 13;
            rastgele ^= rastgele >> 17;
            rastgele ^= rastgele << 5;
            (rastgele as f32 / u32::MAX as f32 - 0.5) * 0.6
        };
        let gecikme = 40 * 48; // 40 ms
        let toplam = 48_000 * 6;
        let uzak: Vec<f32> = (0..toplam + gecikme).map(|_| gurultu()).collect();
        let (mut once, mut sonra) = (0.0f32, 0.0f32);
        for c in 0..toplam / CERCEVE {
            let bas = c * CERCEVE;
            let mut u = [0f32; CERCEVE];
            u.copy_from_slice(&uzak[gecikme + bas..gecikme + bas + CERCEVE]);
            isl.uzak(&u);
            let mut y = [0f32; CERCEVE];
            for i in 0..CERCEVE {
                // gecikmeli yankı + küçük bir yansıma
                y[i] = 0.4 * uzak[bas + i] + 0.1 * uzak[bas + i + gecikme / 2];
            }
            if c >= 400 {
                once += enerji(&y);
            }
            isl.yakin(&mut y);
            if c >= 400 {
                sonra += enerji(&y);
            }
        }
        let erle = 10.0 * (once / sonra.max(1e-12)).log10();
        assert!(erle > 20.0, "yankı azalması {erle:.1} dB");
    }

    #[test]
    fn kapaliyken_dokunmaz() {
        let mut isl = SesIslemci::yeni(IslemAyari::KAPALI);
        let mut c = [0.25f32; CERCEVE];
        isl.yakin(&mut c);
        assert!(c.iter().all(|&x| x == 0.25));
    }

    #[test]
    fn ad_gidip_gelir() {
        for s in GurultuSeviyesi::HEPSI {
            assert_eq!(GurultuSeviyesi::addan(s.ad()), Some(s));
        }
    }
}
