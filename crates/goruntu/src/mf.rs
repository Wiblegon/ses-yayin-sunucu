//! Donanım H.264 kodlayıcı (Media Foundation async MFT: NVIDIA NVENC, AMD AMF, Intel QSV).
//! Giriş NV12 dokuları doğrudan ekran kartında kalır (kopya yok).

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, bail};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Interface, PWSTR};

pub struct DonanimKodlayici {
    t: IMFTransform,
    olaylar: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    aktiflestirici: IMFActivate,
    _yonetici: IMFDXGIDeviceManager,
    pub ad: String,
    ornek_saglar: bool,
    cikis_boyutu: u32,
}

/// Kodlayıcıdan gelen olay.
pub enum Olay {
    GirdiIstiyor,
    CiktiHazir,
    Diger,
}

pub fn mf_baslat() -> Result<()> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).context("Media Foundation başlatılamadı")
    }
}

fn ad_oku(a: &IMFActivate) -> String {
    unsafe {
        let mut p = PWSTR::null();
        let mut n = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut n).is_ok() && !p.is_null() {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            return s;
        }
    }
    "bilinmeyen kodlayıcı".into()
}

impl DonanimKodlayici {
    /// Sistemdeki donanım kodlayıcıları sırayla dener; bu ekran kartıyla çalışan ilkini döndürür.
    pub fn yeni(cihaz: &ID3D11Device, w: u32, h: u32, fps: u32, bit: u32) -> Result<Self> {
        let giris = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let cikis = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let aktiflestiriciler: Vec<IMFActivate> = unsafe {
            let mut dizi: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut n = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&giris),
                Some(&cikis),
                &mut dizi,
                &mut n,
            )
            .context("kodlayıcılar listelenemedi")?;
            let liste = if dizi.is_null() {
                Vec::new()
            } else {
                let v = std::slice::from_raw_parts_mut(dizi, n as usize).iter_mut().filter_map(|a| a.take()).collect();
                CoTaskMemFree(Some(dizi as _));
                v
            };
            liste
        };
        if aktiflestiriciler.is_empty() {
            bail!("donanım H.264 kodlayıcı bulunamadı");
        }
        let mut hatalar = Vec::new();
        for a in aktiflestiriciler {
            let ad = ad_oku(&a);
            match Self::kur(cihaz, a.clone(), ad.clone(), w, h, fps, bit) {
                Ok(k) => return Ok(k),
                Err(e) => {
                    tracing::info!("{ad} kullanılamadı: {e:#}");
                    unsafe {
                        let _ = a.ShutdownObject();
                    }
                    hatalar.push(format!("{ad}: {e:#}"));
                }
            }
        }
        bail!("hiçbir donanım kodlayıcı çalışmadı: {}", hatalar.join("; "))
    }

    fn kur(cihaz: &ID3D11Device, a: IMFActivate, ad: String, w: u32, h: u32, fps: u32, bit: u32) -> Result<Self> {
        unsafe {
            let t: IMFTransform = a.ActivateObject().context("kodlayıcı açılamadı")?;
            let nitelik = t.GetAttributes().context("nitelikler")?;
            if nitelik.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                bail!("eşzamanlı kodlayıcı desteklenmiyor");
            }
            nitelik.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = nitelik.SetUINT32(&MF_LOW_LATENCY, 1);

            let mut jeton = 0u32;
            let mut yonetici = None;
            MFCreateDXGIDeviceManager(&mut jeton, &mut yonetici)?;
            let yonetici = yonetici.context("cihaz yöneticisi")?;
            yonetici.ResetDevice(cihaz, jeton)?;
            t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, yonetici.as_raw() as usize)
                .context("kodlayıcı bu ekran kartıyla çalışmıyor")?;

            let boyut = ((w as u64) << 32) | h as u64;
            let oran = ((fps as u64) << 32) | 1;

            let cikis = MFCreateMediaType()?;
            cikis.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            cikis.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            cikis.SetUINT32(&MF_MT_AVG_BITRATE, bit)?;
            cikis.SetUINT64(&MF_MT_FRAME_SIZE, boyut)?;
            cikis.SetUINT64(&MF_MT_FRAME_RATE, oran)?;
            cikis.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            cikis.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            cikis.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
            t.SetOutputType(0, &cikis, 0).context("çıkış biçimi")?;

            let mut giris_tamam = false;
            for i in 0.. {
                let Ok(tip) = t.GetInputAvailableType(0, i) else { break };
                if tip.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                    tip.SetUINT64(&MF_MT_FRAME_SIZE, boyut)?;
                    tip.SetUINT64(&MF_MT_FRAME_RATE, oran)?;
                    t.SetInputType(0, &tip, 0).context("giriş biçimi")?;
                    giris_tamam = true;
                    break;
                }
            }
            if !giris_tamam {
                bail!("NV12 girişi desteklenmiyor");
            }

            let codec: Option<ICodecAPI> = t.cast().ok();
            if let Some(c) = &codec {
                let ayarla = |api: &windows::core::GUID, v: VARIANT| {
                    let _ = c.SetValue(api, &v);
                };
                ayarla(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
                ayarla(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                ayarla(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bit));
                ayarla(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 10));
                ayarla(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            }

            let bilgi = t.GetOutputStreamInfo(0)?;
            let ornek_saglar = bilgi.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;

            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let olaylar: IMFMediaEventGenerator = t.cast().context("olay üreteci")?;

            Ok(Self {
                t,
                olaylar,
                codec,
                aktiflestirici: a,
                _yonetici: yonetici,
                ad,
                ornek_saglar,
                cikis_boyutu: bilgi.cbSize.max(1 << 20),
            })
        }
    }

    /// Bir sonraki olayı alır. `bekle` false ise olay yoksa hemen `None` döner.
    pub fn olay_al(&self, bekle: bool) -> Result<Option<Olay>> {
        unsafe {
            let bayrak = if bekle { MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0) } else { MF_EVENT_FLAG_NO_WAIT };
            let o = match self.olaylar.GetEvent(bayrak) {
                Ok(o) => o,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
                Err(e) => return Err(e).context("kodlayıcı olayı alınamadı"),
            };
            let tur = MF_EVENT_TYPE(o.GetType()? as i32);
            Ok(Some(if tur == METransformNeedInput {
                Olay::GirdiIstiyor
            } else if tur == METransformHaveOutput {
                Olay::CiktiHazir
            } else {
                Olay::Diger
            }))
        }
    }

    pub fn anahtar_kare_zorla(&self) {
        if let Some(c) = &self.codec {
            unsafe {
                let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
        }
    }

    /// `zaman_us`: akış başından beri mikrosaniye.
    pub fn girdi_ver(&self, doku: &ID3D11Texture2D, zaman_us: u64, kare_suresi_us: u64) -> Result<()> {
        unsafe {
            let tampon = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, doku, 0, false)?;
            let uzunluk = tampon.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
            tampon.SetCurrentLength(uzunluk)?;
            let ornek = MFCreateSample()?;
            ornek.AddBuffer(&tampon)?;
            ornek.SetSampleTime(zaman_us as i64 * 10)?;
            ornek.SetSampleDuration(kare_suresi_us as i64 * 10)?;
            self.t.ProcessInput(0, &ornek, 0).context("kodlayıcıya kare verilemedi")
        }
    }

    /// Hazır çıktıyı alır: (veri, anahtar mı, zaman_us).
    pub fn cikti_al(&self) -> Result<Option<(Vec<u8>, bool, u64)>> {
        unsafe {
            let bos_ornek = if self.ornek_saglar {
                None
            } else {
                let o = MFCreateSample()?;
                o.AddBuffer(&MFCreateMemoryBuffer(self.cikis_boyutu)?)?;
                Some(o)
            };
            let mut tampon = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(bos_ornek),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut durum = 0u32;
            let sonuc = self.t.ProcessOutput(0, &mut tampon, &mut durum);
            let [tampon] = tampon;
            let ornek = ManuallyDrop::into_inner(tampon.pSample);
            drop(ManuallyDrop::into_inner(tampon.pEvents));
            match sonuc {
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let tip = self.t.GetOutputAvailableType(0, 0)?;
                    self.t.SetOutputType(0, &tip, 0)?;
                    return Ok(None);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) => return Err(e).context("kodlayıcıdan çıktı alınamadı"),
                Ok(()) => {}
            }
            let Some(ornek) = ornek else { return Ok(None) };
            let tampon = ornek.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut uzunluk = 0u32;
            tampon.Lock(&mut p, None, Some(&mut uzunluk))?;
            let mut veri = std::slice::from_raw_parts(p, uzunluk as usize).to_vec();
            tampon.Unlock()?;
            let anahtar = ornek.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let zaman_us = (ornek.GetSampleTime().unwrap_or(0) / 10).max(0) as u64;

            // Anahtar karede SPS/PPS yoksa (bazı kodlayıcılar ayrı verir) başına ekle.
            if anahtar && !crate::nal_turleri(&veri).contains(&7) {
                if let Ok(tip) = self.t.GetOutputCurrentType(0) {
                    if let Ok(n) = tip.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                        let mut baslik = vec![0u8; n as usize];
                        if tip.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut baslik, None).is_ok() {
                            baslik.extend_from_slice(&veri);
                            veri = baslik;
                        }
                    }
                }
            }
            Ok(Some((veri, anahtar, zaman_us)))
        }
    }

    pub fn bitir(&self) {
        unsafe {
            let _ = self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.t.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

impl Drop for DonanimKodlayici {
    fn drop(&mut self) {
        unsafe {
            let _ = self.aktiflestirici.ShutdownObject();
        }
    }
}
