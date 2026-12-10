//! Ses hattı.
//!
//! Mikrofon → (mono 48 kHz) → 10 ms çerçeve → Opus → QUIC datagram → karşı taraf
//! → jitter tamponu → Opus çöz → kişi başı kazanç → karıştır → sınırlayıcı → hoparlör.
//!
//! Kodlama mikrofon geri çağrısının içinde, çözme hoparlör geri çağrısının içinde yapılır:
//! arada kuyruk/iş parçacığı yok, bu yüzden ek gecikme yok.

pub mod aygit;
pub mod islem;
pub mod jitter;
pub mod kodek;
pub mod motor;

pub use islem::{GurultuSeviyesi, IslemAyari};
pub use motor::{KisaId, SesMotoru, kisa_id};

/// Örnekleme hızı (Hz).
pub const ORNEKLEME: u32 = 48_000;
/// Bir çerçevedeki örnek sayısı: 10 ms.
pub const CERCEVE: usize = 480;
/// Çerçeve süresi (ms).
pub const CERCEVE_MS: u32 = 10;
