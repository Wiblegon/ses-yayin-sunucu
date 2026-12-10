//! GPU'da ölçekleme + BGRA → NV12 çevirme (D3D11 Video Processor). İşlemciye yük binmez.

use anyhow::{Context, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

/// Çıkış dokusu havuzu: kodlayıcı bir kareyi okurken yenisi başka dokuya yazılır.
const HAVUZ: usize = 6;

pub struct Islemci {
    cihaz: ID3D11Device,
    baglam: ID3D11DeviceContext,
    vcihaz: ID3D11VideoDevice,
    vbaglam: ID3D11VideoContext,
    fps: u32,
    hedef: (u32, u32),
    giris: Option<Giris>,
    cikislar: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    sira: usize,
    okuma: Option<ID3D11Texture2D>,
    i420: Vec<u8>,
}

/// Kaynak boyutuna bağlı nesneler (pencere boyutu değişirse yeniden kurulur).
struct Giris {
    boyut: (u32, u32),
    _numaralandirici: ID3D11VideoProcessorEnumerator,
    islemci: ID3D11VideoProcessor,
    doku: ID3D11Texture2D,
    gorunum: ID3D11VideoProcessorInputView,
}

impl Islemci {
    pub fn yeni(cihaz: &ID3D11Device, baglam: &ID3D11DeviceContext, hedef: (u32, u32), fps: u32) -> Result<Self> {
        let vcihaz: ID3D11VideoDevice = cihaz.cast().context("ekran kartı video işlemeyi desteklemiyor")?;
        let vbaglam: ID3D11VideoContext = baglam.cast().context("video bağlamı")?;
        Ok(Self {
            cihaz: cihaz.clone(),
            baglam: baglam.clone(),
            vcihaz,
            vbaglam,
            fps,
            hedef,
            giris: None,
            cikislar: Vec::new(),
            sira: 0,
            okuma: None,
            i420: Vec::new(),
        })
    }

    fn giris_kur(&mut self, boyut: (u32, u32), bicim: DXGI_FORMAT) -> Result<()> {
        let oran = DXGI_RATIONAL { Numerator: self.fps, Denominator: 1 };
        let tanim = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: oran,
            InputWidth: boyut.0,
            InputHeight: boyut.1,
            OutputFrameRate: oran,
            OutputWidth: self.hedef.0,
            OutputHeight: self.hedef.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let numaralandirici = self.vcihaz.CreateVideoProcessorEnumerator(&tanim).context("video işlemci tanımı")?;
            let islemci = self.vcihaz.CreateVideoProcessor(&numaralandirici, 0).context("video işlemci")?;

            // Yakalanan doku her karede değişir; kendi dokumuza kopyalayıp onu bağlarız.
            let doku_tanimi = D3D11_TEXTURE2D_DESC {
                Width: boyut.0,
                Height: boyut.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: bicim,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut doku = None;
            self.cihaz.CreateTexture2D(&doku_tanimi, None, Some(&mut doku)).context("giriş dokusu")?;
            let doku = doku.context("giriş dokusu boş")?;

            let gorunum_tanimi = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                },
            };
            let mut gorunum = None;
            self.vcihaz
                .CreateVideoProcessorInputView(&doku, &numaralandirici, &gorunum_tanimi, Some(&mut gorunum))
                .context("giriş görünümü")?;
            let gorunum = gorunum.context("giriş görünümü boş")?;

            // Renk: kaynak tam aralık RGB; çıkış BT.601 sınırlı aralık YCbCr (çözücü de bunu bekler).
            let rgb_tam = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let ycbcr_601_sinirli = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 4 };
            self.vbaglam.VideoProcessorSetStreamColorSpace(&islemci, 0, &rgb_tam);
            self.vbaglam.VideoProcessorSetOutputColorSpace(&islemci, &ycbcr_601_sinirli);
            self.vbaglam.VideoProcessorSetStreamFrameFormat(&islemci, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            self.vbaglam.VideoProcessorSetStreamAutoProcessingMode(&islemci, 0, false);

            // En-boy oranı farklıysa (pencere boyutu değişti) siyah kenarlıkla ortala.
            let (hw, hh) = (self.hedef.0 as f64, self.hedef.1 as f64);
            let olcek = (hw / boyut.0 as f64).min(hh / boyut.1 as f64);
            let (ow, oh) = ((boyut.0 as f64 * olcek) as i32, (boyut.1 as f64 * olcek) as i32);
            let x = (self.hedef.0 as i32 - ow) / 2;
            let y = (self.hedef.1 as i32 - oh) / 2;
            let hedef_alan = RECT { left: x, top: y, right: x + ow, bottom: y + oh };
            self.vbaglam.VideoProcessorSetStreamDestRect(&islemci, 0, true, Some(&hedef_alan));
            let siyah = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 0.0625, Cb: 0.5, Cr: 0.5, A: 1.0 },
                },
            };
            self.vbaglam.VideoProcessorSetOutputBackgroundColor(&islemci, true, &siyah);

            if self.cikislar.is_empty() {
                for _ in 0..HAVUZ {
                    let t = D3D11_TEXTURE2D_DESC {
                        Width: self.hedef.0,
                        Height: self.hedef.1,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut d = None;
                    self.cihaz.CreateTexture2D(&t, None, Some(&mut d)).context("NV12 dokusu")?;
                    let d = d.context("NV12 dokusu boş")?;
                    let g = self.cikis_gorunumu_olustur(&numaralandirici, &d)?;
                    self.cikislar.push((d, g));
                }
            } else {
                // Çıkış görünümleri işlemci tanımına bağlıdır; yeni tanımla yeniden oluştur.
                for i in 0..self.cikislar.len() {
                    let doku = self.cikislar[i].0.clone();
                    self.cikislar[i].1 = self.cikis_gorunumu_olustur(&numaralandirici, &doku)?;
                }
            }

            self.giris = Some(Giris { boyut, _numaralandirici: numaralandirici, islemci, doku, gorunum });
        }
        Ok(())
    }

    unsafe fn cikis_gorunumu_olustur(
        &self,
        numaralandirici: &ID3D11VideoProcessorEnumerator,
        doku: &ID3D11Texture2D,
    ) -> Result<ID3D11VideoProcessorOutputView> {
        let tanim = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut g = None;
        unsafe {
            self.vcihaz
                .CreateVideoProcessorOutputView(doku, numaralandirici, &tanim, Some(&mut g))
                .context("çıkış görünümü")?;
        }
        g.context("çıkış görünümü boş")
    }

    /// Yakalanan kareyi hedef boyutta NV12 dokuya çevirir ve o dokuyu döndürür.
    pub fn isle(&mut self, kare: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        let mut tanim = D3D11_TEXTURE2D_DESC::default();
        unsafe { kare.GetDesc(&mut tanim) };
        let boyut = (tanim.Width, tanim.Height);
        if self.giris.as_ref().map(|g| g.boyut) != Some(boyut) {
            self.giris_kur(boyut, tanim.Format)?;
        }
        let g = self.giris.as_ref().context("giriş kurulmadı")?;
        let (cikis, gorunum) = self.cikislar[self.sira % self.cikislar.len()].clone();
        self.sira += 1;
        unsafe {
            self.baglam.CopyResource(&g.doku, kare);
            let akis = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(g.gorunum.clone())),
                ..Default::default()
            };
            let akislar = [akis];
            let sonuc = self.vbaglam.VideoProcessorBlt(&g.islemci, &gorunum, 0, &akislar);
            let [mut akis] = akislar;
            std::mem::ManuallyDrop::drop(&mut akis.pInputSurface);
            sonuc.context("video işlemci çalıştırılamadı")?;
        }
        Ok(cikis)
    }

    /// (Yazılım kodlayıcı için) NV12 dokuyu belleğe okur, I420 olarak döndürür.
    pub fn oku_i420(&mut self, doku: &ID3D11Texture2D) -> Result<&[u8]> {
        let (w, h) = self.hedef;
        unsafe {
            if self.okuma.is_none() {
                let t = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut d = None;
                self.cihaz.CreateTexture2D(&t, None, Some(&mut d)).context("okuma dokusu")?;
                self.okuma = d;
            }
            let okuma = self.okuma.as_ref().context("okuma dokusu")?;
            self.baglam.CopyResource(okuma, doku);
            let mut harita = D3D11_MAPPED_SUBRESOURCE::default();
            self.baglam.Map(okuma, 0, D3D11_MAP_READ, 0, Some(&mut harita)).context("doku okunamadı")?;
            let adim = harita.RowPitch as usize;
            let veri = std::slice::from_raw_parts(harita.pData as *const u8, adim * h as usize * 3 / 2);
            crate::yazilim::nv12_den_i420(veri, adim, w as usize, h as usize, &mut self.i420);
            self.baglam.Unmap(okuma, 0);
        }
        Ok(&self.i420)
    }
}
