//! İzleyici tarafı: H.264 → RGB (OpenH264, yazılım).

use anyhow::{Context, Result};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

pub struct Cozucu {
    d: Decoder,
}

impl Cozucu {
    pub fn yeni() -> Result<Self> {
        Ok(Self { d: Decoder::new().context("H.264 çözücü açılamadı")? })
    }

    /// Bir kareyi çözer, RGB (3 bayt/piksel) olarak `hedef`e yazar ve boyutu döndürür.
    /// Çözücü henüz kare üretmediyse `None`.
    pub fn coz(&mut self, veri: &[u8], hedef: &mut Vec<u8>) -> Result<Option<(u32, u32)>> {
        let Some(yuv) = self.d.decode(veri).context("H.264 çözülemedi")? else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        hedef.resize(w * h * 3, 0);
        yuv.write_rgb8(hedef);
        Ok(Some((w as u32, h as u32)))
    }
}
