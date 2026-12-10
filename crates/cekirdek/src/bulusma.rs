//! Buluşma: "bu odanın hostu şu an kim?" bilgisini merkezi sunucu olmadan paylaşmak.
//!
//! Oda anahtarından türetilen ed25519 anahtarla imzalı küçük bir DNS kaydı, BitTorrent'in
//! herkese açık DHT ağına (mainline) ve pkarr aktarıcılarına yazılır. Şifreyi bilen herkes
//! aynı anahtarı türettiği için kaydı okuyabilir ve (host olunca) yazabilir.

use std::time::Duration;

use anyhow::{Context, Result};
use iroh::EndpointId;
use pkarr::{Client, ResolvePolicy, SignedPacket, Timestamp, dns::rdata::RData};

use crate::oda::OdaAnahtari;

/// Kaydın DNS adı.
const KAYIT_ADI: &str = "_ses-yayin";
/// Host kaydını bu sıklıkla yeniler.
pub const YENILEME_ARALIGI: Duration = Duration::from_secs(60);
/// Bundan eski kayıt "host yok/çıkmış" sayılır.
pub const ESKIME_SURESI: Duration = Duration::from_secs(150);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKaydi {
    pub host: EndpointId,
    /// Kaydın yazıldığı an (Unix mikro saniye).
    pub zaman_us: u64,
}

impl HostKaydi {
    /// Kaydın yaşı. Saatler arası küçük farklarda negatif çıkarsa 0 kabul edilir.
    pub fn yas(&self) -> Duration {
        let simdi = Timestamp::now().as_u64();
        Duration::from_micros(simdi.saturating_sub(self.zaman_us))
    }

    pub fn taze_mi(&self) -> bool {
        self.yas() < ESKIME_SURESI
    }
}

pub struct Bulusma {
    istemci: Client,
    oda: OdaAnahtari,
}

impl Bulusma {
    pub fn yeni(oda: OdaAnahtari) -> Result<Self> {
        let istemci = Client::builder().build().context("pkarr istemcisi kurulamadı")?;
        Ok(Self { istemci, oda })
    }

    /// Ağdaki en güncel host kaydını okur. Kayıt yoksa `None`.
    pub async fn host_oku(&self) -> Result<Option<HostKaydi>> {
        let anahtar = self.oda.bulusma_anahtari().public_key();
        let paket = match self.istemci.resolve(&anahtar, ResolvePolicy::NetworkOnly).await {
            Ok(p) => p,
            Err(pkarr::errors::ResolveError::NotFound) => return Ok(None),
            Err(e) => return Err(e).context("DHT okuması başarısız"),
        };
        Ok(kayit_coz(&paket))
    }

    /// Kendini (ya da verilen id'yi) odanın hostu olarak yazar.
    pub async fn host_yaz(&self, host: EndpointId) -> Result<()> {
        let deger = format!("host={host}");
        let paket = SignedPacket::builder()
            .txt(
                KAYIT_ADI.try_into().context("kayıt adı")?,
                deger.as_str().try_into().context("kayıt değeri")?,
                ESKIME_SURESI.as_secs() as u32,
            )
            .sign(self.oda.bulusma_anahtari())
            .context("kayıt imzalanamadı")?;
        self.istemci
            .publish(&paket)
            .await
            .context("DHT yazması başarısız")?;
        Ok(())
    }
}

fn kayit_coz(paket: &SignedPacket) -> Option<HostKaydi> {
    paket.resource_records(KAYIT_ADI).find_map(|rr| {
        let RData::TXT(txt) = &rr.rdata else {
            return None;
        };
        let deger = txt.attributes().get("host")?.clone()?;
        let host: EndpointId = deger.parse().ok()?;
        Some(HostKaydi {
            host,
            zaman_us: paket.timestamp().as_u64(),
        })
    })
}
