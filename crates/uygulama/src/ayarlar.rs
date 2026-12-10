//! Kalıcı ayarlar: `ayarlar.json` + `kimlik.bin`.
//! Kurulu uygulamada `C:\Program Files\OpenSpeak\veri` (her şey tek klasörde), aksi halde `%APPDATA%\OpenSpeak`.
//!
//! - Oda şifresi ve kimlik (gizli anahtar) Windows DPAPI ile bu kullanıcı hesabına bağlı şifrelenir:
//!   dosya başka bir bilgisayara/hesaba kopyalanırsa açılamaz.
//! - Aynı anda ikinci bir uygulama açılırsa (kilit alınamazsa) o pencere ayarları okur ama yazmaz
//!   ve kalıcı kimlik yerine geçici kimlik kullanır (aynı kimlikle iki kişi olunmasın).
//! - Yazma: önce geçici dosyaya, sonra yerine taşıma (yarıda kesilirse dosya bozulmaz).

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Ayarlar {
    pub sunucu_adi: String,
    pub takma_ad: String,
    /// DPAPI ile şifrelenmiş oda şifresi (onaltılık).
    pub sifre_korumali: Option<String>,
    pub sifreyi_hatirla: bool,
    pub host_olabilir: bool,
    pub dosya_alimi: bool,
    pub dosya_klasoru: Option<PathBuf>,
    pub cozunurluk: String,
    pub fps: String,
    pub kaynak_modu: i32,
    /// Kişi kimliği → ses yüzdesi (%0-500). %100 olanlar saklanmaz.
    pub kisi_sesleri: HashMap<String, u16>,
    /// Yankı giderme / gürültü bastırma / otomatik kazanç.
    pub ses_islem: cekirdek::ses::IslemAyari,
}

impl Default for Ayarlar {
    fn default() -> Self {
        Self {
            sunucu_adi: String::new(),
            takma_ad: String::new(),
            sifre_korumali: None,
            sifreyi_hatirla: true,
            host_olabilir: true,
            dosya_alimi: false,
            dosya_klasoru: None,
            cozunurluk: "2K".into(),
            fps: "60".into(),
            kaynak_modu: 0,
            kisi_sesleri: HashMap::new(),
            ses_islem: cekirdek::ses::IslemAyari::default(),
        }
    }
}

impl Ayarlar {
    pub fn sifre(&self) -> Option<String> {
        let veri = hex_coz(self.sifre_korumali.as_deref()?)?;
        String::from_utf8(koruma_kaldir(&veri)?).ok()
    }

    pub fn sifre_ayarla(&mut self, sifre: Option<&str>) {
        self.sifre_korumali = sifre.filter(|s| !s.is_empty()).and_then(|s| koru(s.as_bytes())).map(|v| hex(&v));
    }

    pub fn kisi_sesi_ayarla(&mut self, id: &str, yuzde: u16) {
        if yuzde == 100 {
            self.kisi_sesleri.remove(id);
        } else {
            self.kisi_sesleri.insert(id.to_string(), yuzde.min(500));
        }
    }
}

pub struct Depo {
    klasor: PathBuf,
    /// `None`: başka bir pencere ayarların sahibi; bu pencere yazmaz.
    _kilit: Option<File>,
    pub ayarlar: Ayarlar,
    pub kimlik: Option<[u8; 32]>,
}

impl Depo {
    pub fn ac() -> Self {
        let klasor = std::env::var_os("SES_YAYIN_AYAR_KLASORU")
            .map(PathBuf::from)
            .or_else(uygulama_veri_klasoru)
            .or_else(|| std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("OpenSpeak")))
            .unwrap_or_else(|| std::env::temp_dir().join("OpenSpeak"));
        let _ = std::fs::create_dir_all(&klasor);
        eski_ayarlari_tasi(&klasor);
        let kilit = kilit_al(&klasor.join("kilit"));
        let yol = klasor.join("ayarlar.json");
        let ayarlar = match std::fs::read(&yol) {
            Ok(b) => {
                // Not Defteri gibi düzenleyiciler UTF-8 BOM ekleyebilir.
                let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
                match serde_json::from_slice(b) {
                    Ok(a) => a,
                    Err(_) => {
                        // Okunamayan dosyanın üstüne yazıp ayarları kaybetme: kenara al.
                        if kilit.is_some() {
                            let _ = std::fs::rename(&yol, klasor.join("ayarlar.bozuk.json"));
                        }
                        Ayarlar::default()
                    }
                }
            }
            Err(_) => Ayarlar::default(),
        };
        let kimlik = if kilit.is_some() { kimlik_yukle_ya_da_uret(&klasor) } else { None };
        Self { klasor, _kilit: kilit, ayarlar, kimlik }
    }

    pub fn yazabilir(&self) -> bool {
        self._kilit.is_some()
    }

    pub fn kaydet(&self) {
        if !self.yazabilir() {
            return;
        }
        if let Ok(json) = serde_json::to_vec_pretty(&self.ayarlar) {
            let _ = guvenli_yaz(&self.klasor.join("ayarlar.json"), &json);
        }
    }
}

/// Kurulu uygulamada her şey tek klasörde: `<kurulum>\veri`. Kurulum programı bu klasörü
/// oluşturup kullanıcılara yazma izni verir. Klasör yoksa ya da yazılamıyorsa `None`
/// (geliştirme sırasında `target\release` altından çalışırken %APPDATA% kullanılır).
fn uygulama_veri_klasoru() -> Option<PathBuf> {
    let veri = std::env::current_exe().ok()?.parent()?.join("veri");
    if !veri.is_dir() {
        return None;
    }
    let deneme = veri.join(".yazma-denemesi");
    std::fs::write(&deneme, b"").ok()?;
    let _ = std::fs::remove_file(deneme);
    Some(veri)
}

/// Eski sürümün (%APPDATA%\ses-yayin) ayarlarını yeni yere bir kez kopyalar.
fn eski_ayarlari_tasi(yeni: &Path) {
    if yeni.join("ayarlar.json").exists() {
        return;
    }
    let Some(eski) = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("ses-yayin")) else { return };
    if eski == yeni {
        return;
    }
    for ad in ["ayarlar.json", "kimlik.bin"] {
        if eski.join(ad).exists() && !yeni.join(ad).exists() {
            let _ = std::fs::copy(eski.join(ad), yeni.join(ad));
        }
    }
}

fn kimlik_yukle_ya_da_uret(klasor: &Path) -> Option<[u8; 32]> {
    let yol = klasor.join("kimlik.bin");
    if let Some(b) = std::fs::read(&yol).ok().and_then(|v| koruma_kaldir(&v)) {
        if let Ok(k) = <[u8; 32]>::try_from(b.as_slice()) {
            return Some(k);
        }
    }
    let yeni = iroh::SecretKey::generate().to_bytes();
    let korumali = koru(&yeni)?;
    guvenli_yaz(&yol, &korumali).ok()?;
    Some(yeni)
}

fn guvenli_yaz(yol: &Path, veri: &[u8]) -> std::io::Result<()> {
    let gecici = yol.with_extension("yeni");
    std::fs::write(&gecici, veri)?;
    std::fs::rename(&gecici, yol)
}

/// Başka bir süreç tutuyorsa `None`.
fn kilit_al(yol: &Path) -> Option<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().create(true).truncate(false).write(true).share_mode(0).open(yol).ok()
    }
    #[cfg(not(windows))]
    {
        std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(yol).ok()
    }
}

fn hex(v: &[u8]) -> String {
    v.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_coz(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

// ---- DPAPI ----

#[cfg(windows)]
fn koru(veri: &[u8]) -> Option<Vec<u8>> {
    dpapi(veri, true)
}

#[cfg(windows)]
fn koruma_kaldir(veri: &[u8]) -> Option<Vec<u8>> {
    dpapi(veri, false)
}

#[cfg(windows)]
fn dpapi(veri: &[u8], koru: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let girdi = CRYPT_INTEGER_BLOB { cbData: veri.len() as u32, pbData: veri.as_ptr() as *mut u8 };
    let mut cikti = CRYPT_INTEGER_BLOB::default();
    // SAFETY: girdi tamponu çağrı boyunca geçerli; çıktı LocalFree ile bırakılır.
    unsafe {
        let sonuc = if koru {
            CryptProtectData(&girdi, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut cikti)
        } else {
            CryptUnprotectData(&girdi, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut cikti)
        };
        sonuc.ok()?;
        let v = std::slice::from_raw_parts(cikti.pbData, cikti.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(cikti.pbData as _)));
        Some(v)
    }
}

// Linux: şimdilik kullanıcıya özel dosya izinlerine güvenilir (ileride gizli anahtar deposu).
#[cfg(not(windows))]
fn koru(veri: &[u8]) -> Option<Vec<u8>> {
    Some(veri.to_vec())
}

#[cfg(not(windows))]
fn koruma_kaldir(veri: &[u8]) -> Option<Vec<u8>> {
    Some(veri.to_vec())
}

#[cfg(test)]
mod testler {
    use super::*;

    #[test]
    fn sifre_gidip_gelir() {
        let mut a = Ayarlar::default();
        a.sifre_ayarla(Some("Abc123xyz-ornek-sifre"));
        let k = a.sifre_korumali.clone().expect("korundu");
        assert!(!k.contains("Abc123"));
        let json = serde_json::to_string(&a).expect("json");
        let b: Ayarlar = serde_json::from_str(&json).expect("geri");
        assert_eq!(b.sifre().as_deref(), Some("Abc123xyz-ornek-sifre"));
    }

    #[test]
    fn eski_dosya_eksik_alanlarla_okunur() {
        let a: Ayarlar = serde_json::from_str(r#"{"takma_ad":"Arda"}"#).expect("json");
        assert_eq!(a.takma_ad, "Arda");
        assert!(a.host_olabilir);
        assert!(!a.dosya_alimi);
        assert_eq!(a.fps, "60");
    }

    #[test]
    fn kisi_sesi_100_saklanmaz() {
        let mut a = Ayarlar::default();
        a.kisi_sesi_ayarla("x", 250);
        assert_eq!(a.kisi_sesleri.get("x"), Some(&250));
        a.kisi_sesi_ayarla("x", 100);
        assert!(a.kisi_sesleri.is_empty());
    }
}
