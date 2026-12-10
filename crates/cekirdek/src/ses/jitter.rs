//! Uyarlamalı jitter tamponu.
//!
//! İnternette paketler düzensiz aralıklarla gelir. Tampon, ölçtüğü düzensizlik kadar
//! (en az 10 ms) paket biriktirip sonra sabit hızda çalar. Ağ iyiyse tampon küçülür → gecikme düşer.

use std::collections::BTreeMap;
use std::time::Instant;

use super::CERCEVE_MS;

/// En az / en çok / başlangıç hedef derinliği (çerçeve sayısı, 1 çerçeve = 10 ms).
const MIN_HEDEF: usize = 1;
const MAKS_HEDEF: usize = 12;
const BASLANGIC_HEDEF: usize = 2;
/// Tampon hedefin bu kadar üstüne çıkarsa en eski paketler atlanır (gecikme birikmesin).
const TASMA_PAYI: usize = 3;
/// Üst üste bu kadar boş çerçeveden sonra "konuşma bitti" sayılır.
const SUSMA_ESIGI: u32 = 4;

#[derive(Debug, PartialEq, Eq)]
pub enum Cikis {
    Paket(Vec<u8>),
    /// Paket gelmedi; çözücü tahminle doldursun.
    Kayip,
    /// Kimse konuşmuyor.
    Sessizlik,
}

pub struct JitterTamponu {
    paketler: BTreeMap<u32, Vec<u8>>,
    siradaki: Option<u32>,
    hedef: usize,
    son_varis: Option<Instant>,
    /// Varış zamanlarındaki düzensizliğin üstel ortalaması (ms).
    sapma_ms: f32,
    bos_sayac: u32,
}

impl Default for JitterTamponu {
    fn default() -> Self {
        Self {
            paketler: BTreeMap::new(),
            siradaki: None,
            hedef: BASLANGIC_HEDEF,
            son_varis: None,
            sapma_ms: 0.0,
            bos_sayac: 0,
        }
    }
}

impl JitterTamponu {
    pub fn hedef_ms(&self) -> u32 {
        self.hedef as u32 * CERCEVE_MS
    }

    pub fn ekle(&mut self, sira: u32, veri: Vec<u8>, simdi: Instant) {
        if let Some(onceki) = self.son_varis.replace(simdi) {
            let aralik = simdi.duration_since(onceki).as_secs_f32() * 1000.0;
            // Konuşma araları (uzun boşluklar) ölçümü bozmasın.
            if aralik < 200.0 {
                let sapma = (aralik - CERCEVE_MS as f32).abs();
                // Yükselişe hızlı, düşüşe yavaş tepki.
                let k = if sapma > self.sapma_ms { 0.2 } else { 0.01 };
                self.sapma_ms += (sapma - self.sapma_ms) * k;
                let gereken = ((self.sapma_ms * 2.0 + 2.0) / CERCEVE_MS as f32).ceil() as usize;
                self.hedef = gereken.clamp(MIN_HEDEF, MAKS_HEDEF);
            }
        }

        if let Some(s) = self.siradaki {
            if sira < s {
                return; // geç kaldı, zaten tahminle çalındı
            }
            if sira - s > 100 {
                // Gönderen yeniden başlamış ya da çok uzun kopukluk: sıfırla.
                self.paketler.clear();
                self.siradaki = None;
            }
        }
        if self.paketler.len() < 200 {
            self.paketler.insert(sira, veri);
        }
    }

    /// Bir sonraki 10 ms çerçeveyi verir (hoparlör saatine göre çağrılır).
    pub fn al(&mut self) -> Cikis {
        let s = match self.siradaki {
            Some(s) => s,
            None => {
                // Başlamak için hedef kadar paket biriksin.
                if self.paketler.len() < self.hedef {
                    return Cikis::Sessizlik;
                }
                *self.paketler.keys().next().expect("boş değil")
            }
        };

        let mut s = s;
        while self.paketler.len() > self.hedef + TASMA_PAYI {
            let (ilk, _) = self.paketler.pop_first().expect("boş değil");
            s = s.max(ilk + 1);
        }
        // Çalma noktasının gerisinde kalanları at.
        while let Some((&ilk, _)) = self.paketler.first_key_value() {
            if ilk < s {
                self.paketler.pop_first();
            } else {
                break;
            }
        }

        if let Some(p) = self.paketler.remove(&s) {
            self.siradaki = Some(s + 1);
            self.bos_sayac = 0;
            return Cikis::Paket(p);
        }

        if self.paketler.is_empty() {
            self.bos_sayac += 1;
            if self.bos_sayac > SUSMA_ESIGI {
                self.siradaki = None;
                return Cikis::Sessizlik;
            }
        }
        self.siradaki = Some(s + 1);
        Cikis::Kayip
    }
}

#[cfg(test)]
mod testler {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sirali_paketler_sirayla_cikar() {
        let mut j = JitterTamponu::default();
        let t = Instant::now();
        // Hedef+taşma payını aşmayacak kadar paket (fazlası bilerek atlanır).
        for i in 0..3u32 {
            j.ekle(i, vec![i as u8], t + Duration::from_millis(10 * i as u64));
        }
        assert_eq!(j.al(), Cikis::Paket(vec![0]));
        assert_eq!(j.al(), Cikis::Paket(vec![1]));
    }

    #[test]
    fn eksik_paket_kayip_doner_ve_devam_eder() {
        let mut j = JitterTamponu::default();
        let t = Instant::now();
        for i in [0u32, 1, 3, 4] {
            j.ekle(i, vec![i as u8], t + Duration::from_millis(10 * i as u64));
        }
        assert_eq!(j.al(), Cikis::Paket(vec![0]));
        assert_eq!(j.al(), Cikis::Paket(vec![1]));
        assert_eq!(j.al(), Cikis::Kayip);
        assert_eq!(j.al(), Cikis::Paket(vec![3]));
    }

    #[test]
    fn konusma_bitince_sessizlige_doner() {
        let mut j = JitterTamponu::default();
        let t = Instant::now();
        j.ekle(0, vec![0], t);
        j.ekle(1, vec![1], t + Duration::from_millis(10));
        j.al();
        j.al();
        let mut sessiz = false;
        for _ in 0..10 {
            if j.al() == Cikis::Sessizlik {
                sessiz = true;
            }
        }
        assert!(sessiz);
    }

    #[test]
    fn birikme_atlanir() {
        let mut j = JitterTamponu::default();
        let t = Instant::now();
        // Hepsi aynı anda gelsin (ani yığılma).
        for i in 0..30u32 {
            j.ekle(i, vec![i as u8], t + Duration::from_millis(10 * i as u64));
        }
        j.al();
        assert!(j.paketler.len() <= j.hedef + TASMA_PAYI);
    }
}
