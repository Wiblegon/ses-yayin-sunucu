//! Ekran paylaşımı için görüntü işleri: yakalama, ölçekleme, H.264 kodlama ve çözme.
//!
//! Yayıncı tarafı (Windows): Windows Graphics Capture → GPU'da ölçekleme + NV12'ye çevirme
//! (D3D11 Video Processor) → donanım H.264 kodlayıcı (Media Foundation: NVENC / AMF / QSV).
//! Donanım kodlayıcı bulunamazsa yazılım kodlayıcı (OpenH264) kullanılır.
//!
//! İzleyici tarafı: OpenH264 çözücü → RGB.

pub mod ayar;
pub mod cozucu;
#[cfg(windows)]
mod islemci;
#[cfg(windows)]
mod mf;
#[cfg(windows)]
pub mod yakalama;
mod yazilim;

pub use ayar::{Cozunurluk, FPS_SECENEKLERI, bit_hizi, hedef_boyut};
pub use cozucu::Cozucu;

/// Kodlanmış bir görüntü karesi (H.264 Annex B).
#[derive(Clone, Debug)]
pub struct KodluKare {
    pub veri: Vec<u8>,
    /// Anahtar kare mi (tek başına çözülebilir; SPS/PPS içerir).
    pub anahtar: bool,
    /// Yakalandığı an (Unix zamanı, mikrosaniye). Gecikme ölçümü için.
    pub zaman_us: u64,
}

pub fn simdi_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// H.264 Annex B akışındaki NAL birimi türleri.
pub fn nal_turleri(veri: &[u8]) -> Vec<u8> {
    let mut turler = Vec::new();
    let mut i = 0;
    while i + 3 < veri.len() {
        if veri[i] == 0 && veri[i + 1] == 0 && veri[i + 2] == 1 {
            turler.push(veri[i + 3] & 0x1f);
            i += 3;
        } else {
            i += 1;
        }
    }
    turler
}
