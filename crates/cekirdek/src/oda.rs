//! Oda anahtarı: sunucu adı + 32 karakterlik şifreden türetilen gizli anahtarlar.
//!
//! Aynı ad + şifreyi giren herkes aynı anahtarları üretir. Bu anahtarlardan:
//! - `bulusma_anahtari`: DHT'de "odanın hostu kim" kaydını imzalamak/okumak için ed25519 anahtar çifti
//! - `dogrulama_anahtari`: bağlanan kişinin şifreyi bildiğini kanıtlamak için gizli anahtar

use anyhow::{Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};

/// Şifre uzunluğu (karakter).
pub const SIFRE_UZUNLUGU: usize = 32;

/// Şifre üretirken kullanılan karakterler (karışan 0/O, 1/l/I hariç).
const ALFABE: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Ad + şifreden türetilmiş oda anahtarları.
#[derive(Clone)]
pub struct OdaAnahtari {
    ad: String,
    bulusma: pkarr::Keypair,
    dogrulama: [u8; 32],
}

impl std::fmt::Debug for OdaAnahtari {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Gizli anahtarlar asla log'a yazılmaz.
        f.debug_struct("OdaAnahtari")
            .field("ad", &self.ad)
            .field("bulusma_kimligi", &self.bulusma.public_key().to_z32())
            .finish_non_exhaustive()
    }
}

impl OdaAnahtari {
    /// Ad ve şifreden anahtarları türetir. Kasıtlı olarak yavaştır (~0.3-1 sn):
    /// şifreyi kaba kuvvetle denemeyi pahalı yapar.
    pub fn turet(ad: &str, sifre: &str) -> Result<Self> {
        let ad = ad_normallestir(ad)?;
        if sifre.chars().count() != SIFRE_UZUNLUGU {
            bail!("şifre tam {SIFRE_UZUNLUGU} karakter olmalı");
        }

        // Tuz: oda adına bağlı. Aynı şifre farklı odalarda farklı anahtar üretir.
        let tuz = blake3::derive_key("ses-yayin-sunucu v1 oda tuzu", ad.as_bytes());

        // 64 MiB bellek, 3 tur, 1 kanal.
        let params = Params::new(64 * 1024, 3, 1, Some(64)).map_err(|e| anyhow!("argon2: {e}"))?;
        let mut cikti = [0u8; 64];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(sifre.as_bytes(), &tuz, &mut cikti)
            .map_err(|e| anyhow!("argon2: {e}"))?;

        let bulusma_tohum = blake3::derive_key("ses-yayin-sunucu v1 bulusma", &cikti);
        let dogrulama = blake3::derive_key("ses-yayin-sunucu v1 dogrulama", &cikti);

        Ok(Self {
            ad,
            bulusma: pkarr::Keypair::from_secret_key(&bulusma_tohum),
            dogrulama,
        })
    }

    pub fn ad(&self) -> &str {
        &self.ad
    }

    pub(crate) fn bulusma_anahtari(&self) -> &pkarr::Keypair {
        &self.bulusma
    }

    /// Bağlantıya özgü kanıt: TLS oturumundan türetilen değer + rol.
    /// Şifreyi bilmeyen bu değeri üretemez; başka bağlantıda tekrar kullanılamaz.
    pub(crate) fn kanit(&self, oturum_degeri: &[u8; 32], rol: Rol) -> [u8; 32] {
        let mut h = blake3::Hasher::new_keyed(&self.dogrulama);
        h.update(oturum_degeri);
        h.update(&[rol as u8]);
        *h.finalize().as_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Rol {
    Baglanan = 1,
    Host = 2,
}

/// Rastgele 32 karakterlik şifre üretir (işletim sisteminin güvenli rastgele kaynağıyla).
pub fn sifre_uret() -> String {
    (0..SIFRE_UZUNLUGU)
        .map(|_| ALFABE[rand::random_range(0..ALFABE.len())] as char)
        .collect()
}

/// Baştaki/sondaki boşlukları atar, küçük harfe çevirir. Böylece "Oda " ve "oda" aynı odadır.
fn ad_normallestir(ad: &str) -> Result<String> {
    let ad = ad.trim().to_lowercase();
    if ad.is_empty() {
        bail!("sunucu adı boş olamaz");
    }
    if ad.chars().count() > 64 {
        bail!("sunucu adı en fazla 64 karakter olabilir");
    }
    Ok(ad)
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn ayni_girdi_ayni_anahtar() {
        let s = sifre_uret();
        let a = OdaAnahtari::turet("Bizim Oda", &s).unwrap();
        let b = OdaAnahtari::turet("  bizim oda ", &s).unwrap();
        assert_eq!(a.bulusma.public_key(), b.bulusma.public_key());
        assert_eq!(a.dogrulama, b.dogrulama);
    }

    #[test]
    fn farkli_sifre_farkli_anahtar() {
        let a = OdaAnahtari::turet("oda", &sifre_uret()).unwrap();
        let b = OdaAnahtari::turet("oda", &sifre_uret()).unwrap();
        assert_ne!(a.bulusma.public_key(), b.bulusma.public_key());
        assert_ne!(a.dogrulama, b.dogrulama);
    }

    #[test]
    fn sifre_uzunlugu_kontrol() {
        assert!(OdaAnahtari::turet("oda", "kisa").is_err());
        assert_eq!(sifre_uret().chars().count(), SIFRE_UZUNLUGU);
    }

    #[test]
    fn kanit_role_bagli() {
        let a = OdaAnahtari::turet("oda", &sifre_uret()).unwrap();
        let o = [7u8; 32];
        assert_ne!(a.kanit(&o, Rol::Baglanan), a.kanit(&o, Rol::Host));
    }
}
