//! Yayın ayarları: çözünürlük, fps, bit hızı.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cozunurluk {
    P480,
    P720,
    P1080,
    /// 1440p (varsayılan)
    K2,
    K4,
}

impl Cozunurluk {
    /// Arayüzdeki sırayla (varsayılan 2K başta).
    pub const HEPSI: [Cozunurluk; 5] = [Self::K2, Self::K4, Self::P1080, Self::P720, Self::P480];

    pub fn yukseklik(self) -> u32 {
        match self {
            Self::P480 => 480,
            Self::P720 => 720,
            Self::P1080 => 1080,
            Self::K2 => 1440,
            Self::K4 => 2160,
        }
    }

    pub fn ad(self) -> &'static str {
        match self {
            Self::P480 => "480p",
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::K2 => "2K",
            Self::K4 => "4K",
        }
    }

    pub fn addan(ad: &str) -> Option<Self> {
        Self::HEPSI.into_iter().find(|c| c.ad().eq_ignore_ascii_case(ad))
    }
}

/// Arayüzdeki fps seçenekleri; varsayılan 60.
pub const FPS_SECENEKLERI: [u32; 6] = [15, 30, 60, 120, 144, 180];

/// Kaynağı seçilen çözünürlüğe en-boy oranını koruyarak sığdırır. Büyütmez.
/// Sonuç çift sayılardır (NV12 şartı) ve genişlik en fazla 4096'dır (H.264 seviye sınırı).
pub fn hedef_boyut(kaynak: (u32, u32), coz: Cozunurluk) -> (u32, u32) {
    let (kw, kh) = (kaynak.0.max(2), kaynak.1.max(2));
    let mut h = coz.yukseklik().min(kh);
    let mut w = (kw as u64 * h as u64 / kh as u64) as u32;
    if w > 4096 {
        w = 4096;
        h = (kh as u64 * w as u64 / kw as u64) as u32;
    }
    (w.max(2) & !1, h.max(2) & !1)
}

/// Ekran içeriği için bit hızı (bit/sn). Yüksek fps'te kare başına biraz daha az bit yeter.
pub fn bit_hizi(genislik: u32, yukseklik: u32, fps: u32) -> u32 {
    let piksel = genislik as f64 * yukseklik as f64;
    let fps = fps.max(1) as f64;
    let bps = piksel * fps * 0.07 * (60.0 / fps).powf(0.4);
    bps.clamp(1_000_000.0, 100_000_000.0) as u32
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn hedef_boyut_buyutmez_ve_oran_korur() {
        assert_eq!(hedef_boyut((2560, 1600), Cozunurluk::K2), (2304, 1440));
        assert_eq!(hedef_boyut((1920, 1080), Cozunurluk::K4), (1920, 1080));
        assert_eq!(hedef_boyut((1920, 1080), Cozunurluk::P720), (1280, 720));
        assert_eq!(hedef_boyut((5120, 1440), Cozunurluk::K2), (4096, 1152));
        assert_eq!(hedef_boyut((801, 601), Cozunurluk::P480), (638, 480));
    }

    #[test]
    fn bit_hizi_makul() {
        let b = bit_hizi(2560, 1440, 60);
        assert!((10_000_000..20_000_000).contains(&b), "{b}");
        assert!(bit_hizi(3840, 2160, 180) <= 100_000_000);
        assert!(bit_hizi(854, 480, 15) >= 1_000_000);
    }
}
