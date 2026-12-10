//! Yankı giderme / gürültü bastırma ölçümü (gerçek konuşma kayıtlarıyla, sentetik oda).
//!
//! Zaman çizelgesi (20 sn), mikrofona giren = oda yankısı(uzak) + yakın konuşma + gürültü:
//!   0-2 sn  sadece gürültü (fan uğultusu + klavye tıkırtısı)
//!   2-8 sn  sadece uzaktaki kişi konuşuyor → hoparlörden mikrofona yankı
//!   8-14 sn sadece ben konuşuyorum (+ gürültü)
//!  14-20 sn ikimiz aynı anda (çift konuşma)
//! Her ayar için çıktı WAV olarak kaydedilir (dinleyip karşılaştırmak için).

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use cekirdek::ses::islem::SesIslemci;
use cekirdek::ses::{CERCEVE, GurultuSeviyesi, IslemAyari};

const HZ: usize = 48_000;

pub fn calistir(uzak: &Path, yakin: &Path, cikis: &Path) -> Result<()> {
    let uzak = wav_oku(uzak)?;
    let yakin = wav_oku(yakin)?;
    std::fs::create_dir_all(cikis)?;
    let n = 20 * HZ;

    // Uzaktaki konuşma 2. sn'de başlar ve sonuna kadar sürer (8-14 arası susar).
    let mut hoparlor = vec![0f32; n];
    for i in 0..n {
        let t = i as f32 / HZ as f32;
        let kaynak_i = if (2.0..8.0).contains(&t) {
            i - 2 * HZ
        } else if t >= 14.0 {
            i - 14 * HZ + 6 * HZ
        } else {
            continue;
        };
        hoparlor[i] = uzak.get(kaynak_i).copied().unwrap_or(0.0) * 0.8;
    }
    // Ben 8. sn'de başlarım.
    let mut ben = vec![0f32; n];
    for i in 8 * HZ..n {
        ben[i] = yakin.get(i - 8 * HZ).copied().unwrap_or(0.0) * 0.6;
    }

    // Oda: 30 ms doğrudan yol + 30-150 ms arası sönümlenen yansımalar.
    let mut rng = Rastgele(0x1234_5678);
    let mut durtu = vec![(30 * 48, 0.35f32)];
    for _ in 0..40 {
        let gecikme = 30 * 48 + (rng.sonraki() * 120.0 * 48.0) as usize;
        let sonum = (-((gecikme - 30 * 48) as f32) / (40.0 * 48.0)).exp();
        durtu.push((gecikme, (rng.sonraki() - 0.5) * 0.12 * sonum));
    }
    let mut yanki = vec![0f32; n];
    for (g, k) in &durtu {
        for i in *g..n {
            yanki[i] += hoparlor[i - g] * k;
        }
    }

    // Gürültü: alçak geçirilmiş beyaz gürültü (fan) + 100 Hz uğultu + klavye tıkırtıları.
    let mut gurultu = vec![0f32; n];
    let mut lp = 0f32;
    let mut sonraki_tik = 0usize;
    for (i, g) in gurultu.iter_mut().enumerate() {
        lp += 0.08 * ((rng.sonraki() - 0.5) * 2.0 - lp);
        *g = lp * 0.035 + (i as f32 * 2.0 * std::f32::consts::PI * 100.0 / HZ as f32).sin() * 0.004;
        if i >= sonraki_tik {
            sonraki_tik = i + ((0.12 + rng.sonraki() * 0.15) * HZ as f32) as usize;
        }
    }
    let mut i = 0;
    while i < n {
        let uzunluk = 150; // ~3 ms
        let genlik = 0.08 + rng.sonraki() * 0.1;
        for j in 0..uzunluk.min(n - i) {
            gurultu[i + j] += (rng.sonraki() - 0.5) * 2.0 * genlik * (-(j as f32) / 30.0).exp();
        }
        i += ((0.12 + rng.sonraki() * 0.15) * HZ as f32) as usize;
    }

    let mikrofon: Vec<f32> = (0..n).map(|i| (yanki[i] + ben[i] + gurultu[i]).clamp(-1.0, 1.0)).collect();
    wav_yaz(&cikis.join("0-mikrofon-ham.wav"), &mikrofon)?;

    let ayarlar = [
        ("1-kapali", IslemAyari::KAPALI),
        ("2-yanki", IslemAyari { yanki_giderme: true, gurultu: GurultuSeviyesi::Kapali, otomatik_kazanc: false }),
        ("3-yanki-orta", IslemAyari { yanki_giderme: true, gurultu: GurultuSeviyesi::Orta, otomatik_kazanc: false }),
        ("4-yanki-guclu", IslemAyari { yanki_giderme: true, gurultu: GurultuSeviyesi::Guclu, otomatik_kazanc: false }),
        ("5-varsayilan", IslemAyari::default()),
    ];

    println!(
        "{:<15} {:>10} {:>10} {:>12} {:>12} {:>14}",
        "ayar", "gürültü↓", "yankı↓", "konuşmam", "çift konuşma", "süre/çerçeve"
    );
    println!("{:<15} {:>10} {:>10} {:>12} {:>12} {:>14}", "", "(0-2 sn)", "(3.5-8)", "(8-14)", "(15-20)", "ort / en kötü");
    for (ad, ayar) in ayarlar {
        let mut isl = SesIslemci::yeni(ayar);
        let mut cikti = vec![0f32; n];
        let (mut toplam_us, mut en_kotu_us) = (0u128, 0u128);
        let cerceveler = n / CERCEVE;
        for c in 0..cerceveler {
            let a = c * CERCEVE;
            let mut ref_ = [0f32; CERCEVE];
            ref_.copy_from_slice(&hoparlor[a..a + CERCEVE]);
            let mut m = [0f32; CERCEVE];
            m.copy_from_slice(&mikrofon[a..a + CERCEVE]);
            let t = Instant::now();
            isl.uzak(&ref_);
            isl.yakin(&mut m);
            let us = t.elapsed().as_micros();
            toplam_us += us;
            en_kotu_us = en_kotu_us.max(us);
            cikti[a..a + CERCEVE].copy_from_slice(&m);
        }
        wav_yaz(&cikis.join(format!("{ad}.wav")), &cikti)?;
        let e = |x: &[f32], s: f32, b: f32| enerji(&x[(s * HZ as f32) as usize..(b * HZ as f32) as usize]);
        let db = |a: f32, b: f32| 10.0 * (a / b.max(1e-12)).log10();
        let gurultu_db = db(e(&mikrofon, 0.5, 2.0), e(&cikti, 0.5, 2.0));
        let yanki_db = db(e(&mikrofon, 3.5, 8.0), e(&cikti, 3.5, 8.0));
        let konusma_db = db(e(&cikti, 8.0, 14.0), e(&ben, 8.0, 14.0));
        let cift_db = db(e(&cikti, 15.0, 20.0), e(&ben, 15.0, 20.0));
        println!(
            "{:<15} {:>8.1} dB {:>7.1} dB {:>9.1} dB {:>9.1} dB {:>7} / {:>4} µs",
            ad,
            gurultu_db,
            yanki_db,
            konusma_db,
            cift_db,
            toplam_us / cerceveler as u128,
            en_kotu_us
        );
    }
    println!(
        "\n'konuşmam' ve 'çift konuşma': çıktının benim temiz sesime oranı (0 dB'e yakın = sesim korunuyor;\n\
         kapalıyken pozitif = gürültü/yankı da ekleniyor). 10 ms'lik çerçeve için bütçe 10000 µs.\n\
         Kayıtlar: {}",
        cikis.display()
    );
    Ok(())
}

fn enerji(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32
}

struct Rastgele(u32);
impl Rastgele {
    /// 0..1
    fn sonraki(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
}

/// 16 bit PCM, mono, 48 kHz WAV.
fn wav_oku(yol: &Path) -> Result<Vec<f32>> {
    let b = std::fs::read(yol).with_context(|| format!("{} okunamadı", yol.display()))?;
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        bail!("WAV değil: {}", yol.display());
    }
    let mut i = 12;
    let mut bicim_tamam = false;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let boy = u32::from_le_bytes(b[i + 4..i + 8].try_into()?) as usize;
        let govde = &b[i + 8..(i + 8 + boy).min(b.len())];
        if id == b"fmt " {
            let kanal = u16::from_le_bytes(govde[2..4].try_into()?);
            let hz = u32::from_le_bytes(govde[4..8].try_into()?);
            let bit = u16::from_le_bytes(govde[14..16].try_into()?);
            if kanal != 1 || hz != 48_000 || bit != 16 {
                bail!("48 kHz 16 bit mono olmalı ({kanal} kanal, {hz} Hz, {bit} bit)");
            }
            bicim_tamam = true;
        } else if id == b"data" {
            if !bicim_tamam {
                bail!("fmt parçası yok");
            }
            return Ok(govde.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect());
        }
        i += 8 + boy + (boy & 1);
    }
    bail!("data parçası yok")
}

fn wav_yaz(yol: &PathBuf, ornekler: &[f32]) -> Result<()> {
    let veri = ornekler.len() * 2;
    let mut b = Vec::with_capacity(44 + veri);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + veri) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&96_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(veri as u32).to_le_bytes());
    for x in ornekler {
        b.extend_from_slice(&((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(yol, b)?;
    Ok(())
}
