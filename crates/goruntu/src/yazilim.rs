//! Yazılım H.264 kodlayıcı (OpenH264): donanım kodlayıcı yoksa yedek.

use anyhow::{Context, Result};
use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, RateControlMode, UsageType,
};
use openh264::formats::YUVSlices;

pub struct YazilimKodlayici {
    e: Encoder,
    w: usize,
    h: usize,
}

impl YazilimKodlayici {
    pub fn yeni(w: u32, h: u32, fps: u32, bit: u32) -> Result<Self> {
        let ayar = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bit))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .complexity(Complexity::Low)
            .num_threads(4)
            .background_detection(false)
            .skip_frames(true);
        let e = Encoder::with_api_config(OpenH264API::from_source(), ayar).context("OpenH264 kodlayıcı açılamadı")?;
        Ok(Self { e, w: w as usize, h: h as usize })
    }

    /// I420 (Y düzlemi, sonra U, sonra V) bir kareyi kodlar.
    pub fn kodla(&mut self, i420: &[u8], anahtar_zorla: bool) -> Result<Option<(Vec<u8>, bool)>> {
        if anahtar_zorla {
            self.e.force_intra_frame();
        }
        let (w, h) = (self.w, self.h);
        let y = &i420[..w * h];
        let u = &i420[w * h..w * h + w * h / 4];
        let v = &i420[w * h + w * h / 4..w * h * 3 / 2];
        let kaynak = YUVSlices::new((y, u, v), (w, h), (w, w / 2, w / 2));
        let akis = self.e.encode(&kaynak).context("OpenH264 kodlama")?;
        let tur = akis.frame_type();
        if matches!(tur, FrameType::Skip | FrameType::Invalid) {
            return Ok(None);
        }
        Ok(Some((akis.to_vec(), matches!(tur, FrameType::IDR | FrameType::I))))
    }
}

/// NV12'yi (Y + karışık UV) I420'ye (Y + U + V) çevirir.
pub fn nv12_den_i420(nv12: &[u8], satir_adimi: usize, w: usize, h: usize, hedef: &mut Vec<u8>) {
    hedef.resize(w * h * 3 / 2, 0);
    let (y_hedef, uv_hedef) = hedef.split_at_mut(w * h);
    for satir in 0..h {
        y_hedef[satir * w..(satir + 1) * w].copy_from_slice(&nv12[satir * satir_adimi..satir * satir_adimi + w]);
    }
    let uv = &nv12[satir_adimi * h..];
    let (u_hedef, v_hedef) = uv_hedef.split_at_mut(w * h / 4);
    for satir in 0..h / 2 {
        let kaynak = &uv[satir * satir_adimi..satir * satir_adimi + w];
        for x in 0..w / 2 {
            u_hedef[satir * (w / 2) + x] = kaynak[2 * x];
            v_hedef[satir * (w / 2) + x] = kaynak[2 * x + 1];
        }
    }
}
