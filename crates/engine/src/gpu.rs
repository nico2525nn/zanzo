//! GPU の装置と、縮小＋NV12 への変換。映像はメインメモリを通らない。

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice1};
use windows::core::Interface;

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        Self::with(1)
    }
    /// `priority` は、同じ GPU を使う他の仕事に対する優先度（-7〜7）。
    pub fn with(priority: i32) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT | if crate::trying("single") { D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS } else { D3D11_CREATE_DEVICE_FLAG(0) },
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device: ID3D11Device = device.context("no GPU")?;
        // エンコーダーが別スレッドから同じ装置を使う
        unsafe {
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let dxgi: IDXGIDevice1 = device.cast()?;
            dxgi.SetMaximumFrameLatency(1)?;
            // 管理者権限が要る範囲（1より上）には上げない。だめでも続ける
            dxgi.cast::<IDXGIDevice>()?.SetGPUThreadPriority(priority).ok();
        }
        Ok(Self { device, context: context.context("no GPU")? })
    }
}

/// 縦横比を保って収めた大きさ（偶数）。拡大はしない。
pub fn fit(width: u32, height: u32, max_height: u32) -> (u32, u32) {
    let h = height.min(max_height).max(2) & !1;
    let w = ((u64::from(width) * u64::from(h) + u64::from(height) / 2) / u64::from(height.max(1))) as u32;
    (((w + 1) & !1).clamp(2, 4096), h)
}

/// BGRA → NV12。GPU の映像処理回路が縮小と色変換を1回で済ませる。
pub struct Converter {
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    list: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    source: (u32, u32),
    target: (u32, u32),
    inputs: Vec<(usize, u32, ID3D11VideoProcessorInputView)>,
    outputs: Vec<(usize, u32, ID3D11VideoProcessorOutputView)>,
}

impl Converter {
    pub fn new(gpu: &Gpu, source: (u32, u32), target: (u32, u32), fps: u32) -> Result<Self> {
        Self::from(gpu, source, target, fps, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)
    }
    /// 復号した映像（NV12 など）から。
    pub fn decoded(gpu: &Gpu, source: (u32, u32), target: (u32, u32), fps: u32) -> Result<Self> {
        Self::from(gpu, source, target, fps, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)
    }
    fn from(gpu: &Gpu, source: (u32, u32), target: (u32, u32), fps: u32, space: DXGI_COLOR_SPACE_TYPE) -> Result<Self> {
        let video: ID3D11VideoDevice = gpu.device.cast()?;
        let context: ID3D11VideoContext1 = gpu.context.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: source.0,
            InputHeight: source.1,
            OutputFrameRate: rate,
            OutputWidth: target.0,
            OutputHeight: target.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let list = video.CreateVideoProcessorEnumerator(&desc)?;
            let processor = video.CreateVideoProcessor(&list, 0)?;
            context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            context.VideoProcessorSetStreamColorSpace1(&processor, 0, space);
            context.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            Ok(Self { video, context, list, processor, source, target, inputs: Vec::new(), outputs: Vec::new() })
        }
    }

    pub fn source(&self) -> (u32, u32) {
        self.source
    }

    pub fn run(&mut self, from: &ID3D11Texture2D, to: &ID3D11Texture2D, slice: u32) -> Result<()> {
        self.run_slice(from, 0, to, slice)
    }
    pub fn run_slice(&mut self, from: &ID3D11Texture2D, layer: u32, to: &ID3D11Texture2D, slice: u32) -> Result<()> {
        let key = from.as_raw() as usize;
        if !self.inputs.iter().any(|(k, l, _)| (*k, *l) == (key, layer)) {
            // 取得側は2〜3枚、復号側は20枚ほどを使い回すだけ。それ以上溜まったら作り直された残り
            if self.inputs.len() >= if layer == 0 { 4 } else { 32 } {
                self.inputs.clear();
            }
            let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: layer } },
            };
            let mut v = None;
            unsafe { self.video.CreateVideoProcessorInputView(from, &self.list, &desc, Some(&mut v))? };
            self.inputs.push((key, layer, v.context("could not prepare GPU input")?));
        }
        let out = to.as_raw() as usize;
        if !self.outputs.iter().any(|(k, s, _)| (*k, *s) == (out, slice)) {
            if self.outputs.len() >= 16 {
                self.outputs.clear();
            }
            let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2DArray: D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 },
                },
            };
            let mut v = None;
            unsafe { self.video.CreateVideoProcessorOutputView(to, &self.list, &desc, Some(&mut v))? };
            self.outputs.push((out, slice, v.context("could not prepare GPU output")?));
        }
        let input = &self.inputs.iter().find(|(k, l, _)| (*k, *l) == (key, layer)).expect("cached").2;
        let output = &self.outputs.iter().find(|(k, s, _)| (*k, *s) == (out, slice)).expect("cached").2;
        // 途中で窓の大きさが変わっても、録画の大きさは変えずに黒い帯を付ける
        let (w, h) = (self.target.0 as i32, self.target.1 as i32);
        let scale = (f64::from(w) / f64::from(self.source.0)).min(f64::from(h) / f64::from(self.source.1));
        let (dw, dh) = ((f64::from(self.source.0) * scale).round() as i32, (f64::from(self.source.1) * scale).round() as i32);
        // 比のずれが1画素以内なら全面に合わせる
        let (dw, dh) = (if (w - dw).abs() <= 2 { w } else { dw & !1 }, if (h - dh).abs() <= 2 { h } else { dh & !1 });
        let (x, y) = (((w - dw) / 2) & !1, ((h - dh) / 2) & !1);
        let dest = RECT { left: x, top: y, right: x + dw, bottom: y + dh };
        let src = RECT { left: 0, top: 0, right: self.source.0 as i32, bottom: self.source.1 as i32 };
        unsafe {
            self.context.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src));
            self.context.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dest));
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(input.clone())),
                ..Default::default()
            };
            let mut streams = [stream];
            let r = self.context.VideoProcessorBlt(&self.processor, output, 0, &streams);
            std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            r?;
        }
        Ok(())
    }
}
