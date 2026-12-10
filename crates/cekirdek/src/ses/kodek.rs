//! Opus kodlayıcı/çözücü ayarları.

use anyhow::{Result, anyhow};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};

use super::{CERCEVE, ORNEKLEME};

/// Konuşma için bit hızı. 10 ms çerçevede ~80 bayt.
const BIT_HIZI: i32 = 64_000;

pub struct Kodlayici {
    ic: Encoder,
    tampon: [u8; 1500],
}

impl Kodlayici {
    pub fn yeni() -> Result<Self> {
        // RESTRICTED_LOWDELAY: algoritmik gecikme 2.5 ms (VOIP modunda 6.5 ms).
        let mut ic = Encoder::new(ORNEKLEME, Channels::Mono, Application::LowDelay)
            .map_err(|e| anyhow!("opus kodlayıcı: {e}"))?;
        ic.set_bitrate(Bitrate::Bits(BIT_HIZI))
            .map_err(|e| anyhow!("opus bit hızı: {e}"))?;
        ic.set_vbr(true).map_err(|e| anyhow!("opus vbr: {e}"))?;
        Ok(Self { ic, tampon: [0; 1500] })
    }

    /// 10 ms'lik mono çerçeveyi kodlar.
    pub fn kodla(&mut self, cerceve: &[f32; CERCEVE]) -> Result<&[u8]> {
        let n = self
            .ic
            .encode_float(cerceve, &mut self.tampon)
            .map_err(|e| anyhow!("opus kodlama: {e}"))?;
        Ok(&self.tampon[..n])
    }
}

pub struct Cozucu {
    ic: Decoder,
}

impl Cozucu {
    pub fn yeni() -> Result<Self> {
        let ic = Decoder::new(ORNEKLEME, Channels::Mono).map_err(|e| anyhow!("opus çözücü: {e}"))?;
        Ok(Self { ic })
    }

    /// Paketi çözer. `None` = paket kayıp, Opus tahminle doldurur (PLC).
    pub fn coz(&mut self, paket: Option<&[u8]>, cikti: &mut [f32; CERCEVE]) {
        let sonuc = self.ic.decode_float(paket.unwrap_or(&[]), cikti, false);
        if !matches!(sonuc, Ok(n) if n == CERCEVE) {
            cikti.fill(0.0);
        }
    }
}
