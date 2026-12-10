//! P2P bağlantı katmanı (iroh / QUIC).
//!
//! Her bağlantıda önce "oda doğrulaması" yapılır: iki taraf da oda şifresini bildiğini,
//! o bağlantının TLS oturumuna bağlı bir kanıtla gösterir. Kanıt tutmazsa bağlantı kapanır.
//! Şifreyi bilmeyen biri host'un adresini bulsa bile odaya giremez.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Connection, Incoming, QuicTransportConfig, RecvStream, SendStream, presets},
};

use crate::oda::{OdaAnahtari, Rol};

/// Uygulama protokol kimliği. Sürüm değişince sonu artırılır.
pub const ALPN: &[u8] = b"ses-yayin/0";
const KANIT_ETIKETI: &[u8] = b"ses-yayin oda dogrulama v1";
const EL_SIKISMA_SURESI: Duration = Duration::from_secs(15);
/// Bu süre hiç paket gelmezse bağlantı kopmuş sayılır.
const BOSTA_ZAMAN_ASIMI: Duration = Duration::from_secs(5);
/// Konuşma olmasa da bu aralıkla küçük canlılık paketi gönderilir.
const CANLILIK_ARALIGI: Duration = Duration::from_secs(1);
const MAKS_AD: usize = 64;

/// Kapatma kodları.
pub mod kod {
    pub const YANLIS_SIFRE: u32 = 1;
    pub const PROTOKOL_HATASI: u32 = 2;
}

/// Bu bilgisayarın ağdaki düğümü.
#[derive(Clone)]
pub struct Dugum {
    endpoint: Endpoint,
    oda: OdaAnahtari,
    takma_ad: String,
}

/// Doğrulanmış bir bağlantı.
pub struct Eslesme {
    pub baglanti: Connection,
    pub karsi_ad: String,
    gonder: SendStream,
    al: RecvStream,
}

impl Dugum {
    pub async fn baslat(oda: OdaAnahtari, takma_ad: &str) -> Result<Self> {
        Self::baslat_kimlikle(oda, takma_ad, None).await
    }

    /// `kimlik` verilirse her açılışta aynı kimlikle (EndpointId) çıkılır; yoksa rastgele.
    pub async fn baslat_kimlikle(oda: OdaAnahtari, takma_ad: &str, kimlik: Option<iroh::SecretKey>) -> Result<Self> {
        let takma_ad = takma_ad.trim();
        if takma_ad.is_empty() || takma_ad.len() > MAKS_AD {
            bail!("takma ad 1-{MAKS_AD} bayt olmalı");
        }
        // Çöken/kopan karşı taraf ~5 sn içinde fark edilsin (varsayılan 30 sn): host devri için şart.
        let tasima = QuicTransportConfig::builder()
            .max_idle_timeout(Some(BOSTA_ZAMAN_ASIMI.try_into().context("zaman aşımı")?))
            .keep_alive_interval(CANLILIK_ARALIGI)
            .default_path_keep_alive_interval(CANLILIK_ARALIGI)
            .build();
        let mut kurucu = Endpoint::builder(presets::N0).transport_config(tasima).alpns(vec![ALPN.to_vec()]);
        if let Some(k) = kimlik {
            kurucu = kurucu.secret_key(k);
        }
        let endpoint = kurucu
            .bind()
            .await
            .context("ağ uç noktası açılamadı")?;
        Ok(Self {
            endpoint,
            oda,
            takma_ad: takma_ad.to_string(),
        })
    }

    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn oda(&self) -> &OdaAnahtari {
        &self.oda
    }

    /// Aktarıcı (relay) sunucusuna bağlanıp internetten ulaşılabilir olana kadar bekler.
    pub async fn hazir(&self) {
        self.endpoint.online().await;
    }

    /// Host'a bağlanır ve oda doğrulamasını yapar.
    pub async fn baglan(&self, host: EndpointId) -> Result<Eslesme> {
        let baglanti = self
            .endpoint
            .connect(host, ALPN)
            .await
            .context("host'a bağlanılamadı")?;
        tokio::time::timeout(EL_SIKISMA_SURESI, self.el_sikis_baglanan(baglanti))
            .await
            .context("el sıkışma zaman aşımı")?
    }

    /// Sıradaki gelen bağlantı girişimi. Uç nokta kapanınca `None`.
    /// Doğrulama `gelen_dogrula` ile ayrı görevde yapılır ki yavaş biri diğerlerini bekletmesin.
    pub async fn sonraki_gelen(&self) -> Option<Incoming> {
        self.endpoint.accept().await
    }

    /// Gelen bağlantıyı kurar ve oda doğrulamasını yapar.
    pub async fn gelen_dogrula(&self, gelen: Incoming) -> Result<Eslesme> {
        tokio::time::timeout(EL_SIKISMA_SURESI, async {
            let baglanti = gelen.await.context("gelen bağlantı kurulamadı")?;
            self.el_sikis_host(baglanti).await
        })
        .await
        .context("el sıkışma zaman aşımı")?
    }

    pub async fn kapat(&self) {
        self.endpoint.close().await;
    }

    async fn el_sikis_baglanan(&self, baglanti: Connection) -> Result<Eslesme> {
        let oturum = oturum_degeri(&baglanti)?;
        let (mut gonder, mut al) = baglanti.open_bi().await.context("akış açılamadı")?;

        mesaj_yaz(&mut gonder, &self.oda.kanit(&oturum, Rol::Baglanan), &self.takma_ad).await?;

        let (kanit, karsi_ad) = match mesaj_oku(&mut al).await {
            Ok(m) => m,
            Err(e) => {
                if let Some(neden) = baglanti.close_reason() {
                    bail!("host bağlantıyı reddetti: {neden}");
                }
                return Err(e);
            }
        };
        if !kanit_esit(&kanit, &self.oda.kanit(&oturum, Rol::Host)) {
            baglanti.close(kod::YANLIS_SIFRE.into(), b"host dogrulanamadi");
            bail!("host bu odanın şifresini bilmiyor (sahte host?)");
        }
        Ok(Eslesme { baglanti, karsi_ad, gonder, al })
    }

    async fn el_sikis_host(&self, baglanti: Connection) -> Result<Eslesme> {
        let oturum = oturum_degeri(&baglanti)?;
        let (mut gonder, mut al) = baglanti.accept_bi().await.context("akış bekleniyordu")?;

        let (kanit, karsi_ad) = match mesaj_oku(&mut al).await {
            Ok(m) => m,
            Err(e) => {
                baglanti.close(kod::PROTOKOL_HATASI.into(), b"protokol hatasi");
                return Err(e);
            }
        };
        if !kanit_esit(&kanit, &self.oda.kanit(&oturum, Rol::Baglanan)) {
            baglanti.close(kod::YANLIS_SIFRE.into(), b"yanlis sifre");
            bail!("yanlış şifreyle bağlanma denemesi: {}", baglanti.remote_id().fmt_short());
        }

        mesaj_yaz(&mut gonder, &self.oda.kanit(&oturum, Rol::Host), &self.takma_ad).await?;
        Ok(Eslesme { baglanti, karsi_ad, gonder, al })
    }
}

impl Eslesme {
    pub fn karsi_id(&self) -> EndpointId {
        self.baglanti.remote_id()
    }

    /// Kontrol akışını yazma/okuma uçlarına ayırır (ayrı görevlerde kullanmak için).
    pub fn parcala(self) -> (Connection, String, SendStream, RecvStream) {
        (self.baglanti, self.karsi_ad, self.gonder, self.al)
    }

    /// Seçili ağ yolu: doğrudan mı, aktarıcı üzerinden mi, ve QUIC'in ölçtüğü RTT.
    pub fn yol_bilgisi(&self) -> String {
        yol_bilgisi(&self.baglanti)
    }
}

/// Seçili ağ yolu: doğrudan mı, aktarıcı üzerinden mi, ve QUIC'in ölçtüğü RTT.
pub fn yol_bilgisi(baglanti: &Connection) -> String {
    let yollar = baglanti.paths();
    match yollar.iter().find(|y| y.is_selected()) {
        Some(y) => {
            let tur = if y.is_relay() { "aktarıcı (relay)" } else { "doğrudan P2P" };
            format!("{tur}, RTT {:.1} ms", y.rtt().as_secs_f64() * 1000.0)
        }
        None => "yol yok".to_string(),
    }
}

/// Kontrol mesajı yazar: [uzunluk u32 LE][JSON].
pub async fn kontrol_yaz<T: serde::Serialize>(gonder: &mut SendStream, mesaj: &T) -> Result<()> {
    let json = serde_json::to_vec(mesaj)?;
    let mut buf = Vec::with_capacity(4 + json.len());
    buf.extend_from_slice(&(json.len() as u32).to_le_bytes());
    buf.extend_from_slice(&json);
    gonder.write_all(&buf).await.context("kontrol mesajı yazılamadı")?;
    Ok(())
}

/// Kontrol mesajı okur. Akış düzgün kapandıysa `None`.
pub async fn kontrol_oku<T: serde::de::DeserializeOwned>(al: &mut RecvStream) -> Result<Option<T>> {
    const MAKS: usize = 1 << 20;
    let mut uzunluk = [0u8; 4];
    if al.read_exact(&mut uzunluk).await.is_err() {
        return Ok(None);
    }
    let uzunluk = u32::from_le_bytes(uzunluk) as usize;
    if uzunluk > MAKS {
        bail!("kontrol mesajı çok büyük ({uzunluk} bayt)");
    }
    let mut json = vec![0u8; uzunluk];
    al.read_exact(&mut json).await.context("kontrol mesajı yarım kaldı")?;
    Ok(Some(serde_json::from_slice(&json).context("kontrol mesajı çözülemedi")?))
}

fn oturum_degeri(baglanti: &Connection) -> Result<[u8; 32]> {
    let mut cikti = [0u8; 32];
    baglanti
        .export_keying_material(&mut cikti, KANIT_ETIKETI, b"")
        .map_err(|e| anyhow::anyhow!("oturum anahtarı türetilemedi: {e:?}"))?;
    Ok(cikti)
}

/// Sabit zamanlı karşılaştırma (blake3::Hash'in eşitliği sabit zamanlıdır).
fn kanit_esit(a: &[u8; 32], b: &[u8; 32]) -> bool {
    blake3::Hash::from_bytes(*a) == blake3::Hash::from_bytes(*b)
}

/// Biçim: [kanıt 32 bayt][ad uzunluğu 1 bayt][ad]
async fn mesaj_yaz(gonder: &mut SendStream, kanit: &[u8; 32], ad: &str) -> Result<()> {
    let mut buf = Vec::with_capacity(33 + ad.len());
    buf.extend_from_slice(kanit);
    buf.push(ad.len() as u8);
    buf.extend_from_slice(ad.as_bytes());
    gonder.write_all(&buf).await.context("el sıkışma yazılamadı")?;
    Ok(())
}

async fn mesaj_oku(al: &mut RecvStream) -> Result<([u8; 32], String)> {
    let mut kanit = [0u8; 32];
    al.read_exact(&mut kanit).await.context("el sıkışma okunamadı")?;
    let mut uzunluk = [0u8; 1];
    al.read_exact(&mut uzunluk).await.context("el sıkışma okunamadı")?;
    let uzunluk = uzunluk[0] as usize;
    if uzunluk == 0 || uzunluk > MAKS_AD {
        bail!("geçersiz ad uzunluğu");
    }
    let mut ad = vec![0u8; uzunluk];
    al.read_exact(&mut ad).await.context("el sıkışma okunamadı")?;
    let ad = String::from_utf8(ad).context("ad UTF-8 değil")?;
    Ok((kanit, ad))
}
