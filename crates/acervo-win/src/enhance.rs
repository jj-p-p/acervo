//! Video quality enhancement with the driver's D3D11 video processor (ADR-0022):
//! deinterlacing, noise reduction and scaling, with NVIDIA RTX super resolution (or
//! Intel's) when the driver offers it.
//!
//! Chain: Media Foundation decodes to NV12 in memory (the reader's video processor
//! only converts format and rotates; it does not scale or deinterlace) → the frame is uploaded to the GPU →
//! enhancement stages ([`EnhanceStage`], texture to texture) → it is downloaded to memory → Media Foundation
//! H.264 or HEVC encoder (hardware if available) into MP4, with AAC audio.
//!
//! The stages share a minimal contract (input texture, output texture) so that
//! an ONNX super-resolution model with Windows ML (Real-ESRGAN, ADR-0022) joins as one more
//! stage without touching reading, writing or the rest of the chain.
//!
//! Everything runs in its own watched thread ([`crate::transcode::watched`]): if it does not
//! advance in 60 s it is considered hung. The original is never opened for writing.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acervo_core::enhance::{
    filter_level, mean_abs_diff, vendor_of, Denoise, EnhanceCaps, EnhancePlan, EnhanceSource, GpuVendor, Interlace, OutputCodec, Stage,
    Upscaler, ENGAGED_DIFF,
};
use windows::core::{Interface, GUID};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
};
use windows::Win32::Media::MediaFoundation::*;

use crate::transcode::{
    attributes, compact_nv12, duration_of, find_streams, hi_lo, nv12_layout, nv12_sample, open_reader, pack, pcm_type, rotation_of,
    video_type, watched, with_locked, with_timeout, MfSession, STALL_TIMEOUT,
};
use crate::util::to_io;

/// NVIDIA super-resolution extension (RTX Video Super Resolution) for
/// `VideoProcessorSetStreamExtension`. The same one Chromium, mpv and VLC use.
pub const NVIDIA_PPE_GUID: GUID = GUID::from_u128(0xd43ce1b3_1f4b_48ac_baee_c3c25375e6f7);
const NVIDIA_VSR_VERSION: u32 = 0x1;
const NVIDIA_VSR_METHOD: u32 = 0x2;

/// Intel VPE extension (super resolution on recent Intel GPUs). Untested on Intel
/// hardware (ADR-0022): if the driver rejects it, common scaling is used.
pub const INTEL_VPE_GUID: GUID = GUID::from_u128(0xedd1d4b9_8659_4cbc_a4d6_9831a2163ac3);
const INTEL_FN_VERSION: u32 = 0x01;
const INTEL_FN_MODE: u32 = 0x20;
const INTEL_FN_SCALING: u32 = 0x37;
const INTEL_VERSION_3: u32 = 0x0003;
const INTEL_MODE_PREPROC: u32 = 0x01;
const INTEL_SCALING_SUPER_RESOLUTION: u32 = 0x02;

#[repr(C)]
struct NvidiaStreamExtension {
    version: u32,
    method: u32,
    enable: u32,
}

#[repr(C)]
struct IntelVpeExtension {
    function: u32,
    param: *mut core::ffi::c_void,
}

fn d3d<T>(r: windows::core::Result<T>, what: &str) -> io::Result<T> {
    r.map_err(|e| io::Error::other(format!("{what}: {}", to_io(e))))
}

// ------------------------------------------------------------------ GPU

/// D3D11 device with video support, on the high-performance GPU.
#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub video_device: ID3D11VideoDevice,
    pub video_context: ID3D11VideoContext,
    pub vendor: GpuVendor,
    pub name: String,
}

impl Gpu {
    /// Creates the device on the high-performance GPU (the dedicated one on a hybrid laptop).
    pub fn new() -> io::Result<Self> {
        // SAFETY: high_performance_adapter is an unsafe fn that takes no pointers; the adapter it returns is an owned COM interface, and GetDesc1 writes into the local desc.
        unsafe {
            let adapter = high_performance_adapter()?;
            let desc = d3d(adapter.GetDesc1(), "descripción de la GPU")?;
            let name_len = desc.Description.iter().position(|c| *c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..name_len]).trim().to_string();
            let mut device = None;
            let mut context = None;
            d3d(
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                ),
                "no se pudo crear el dispositivo de video de la GPU",
            )?;
            let device: ID3D11Device = device.ok_or_else(|| io::Error::other("sin dispositivo D3D11"))?;
            let context: ID3D11DeviceContext = context.ok_or_else(|| io::Error::other("sin contexto D3D11"))?;
            let video_device: ID3D11VideoDevice = d3d(device.cast(), "la GPU no tiene procesador de video")?;
            let video_context: ID3D11VideoContext = d3d(context.cast(), "la GPU no tiene procesador de video")?;
            Ok(Self { device, context, video_device, video_context, vendor: vendor_of(desc.VendorId), name })
        }
    }

    fn texture(&self, w: u32, h: u32, format: DXGI_FORMAT, usage: D3D11_USAGE, bind: u32, cpu: u32) -> io::Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut tex = None;
        // SAFETY: self.device is the live D3D11 device of this GPU; desc is a live texture description; tex is an out Option that the call fills in.
        d3d(unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut tex)) }, "textura de video")?;
        tex.ok_or_else(|| io::Error::other("sin textura"))
    }

    /// GPU texture the video processor can read and write.
    fn gpu_texture(&self, w: u32, h: u32, format: DXGI_FORMAT) -> io::Result<ID3D11Texture2D> {
        self.texture(w, h, format, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0)
    }
}

/// # Safety
/// Creates DXGI objects only; no pointer from the caller is kept. The adapter returned is an owned
/// COM interface that the caller releases by dropping it.
unsafe fn high_performance_adapter() -> io::Result<IDXGIAdapter1> {
    // SAFETY: CreateDXGIFactory1 takes no pointers; the factory it returns is owned by the local factory and released at the end of the scope.
    let factory: IDXGIFactory1 = d3d(unsafe { CreateDXGIFactory1() }, "DXGI")?;
    // SAFETY: a is the adapter the closure borrows for the call; GetDesc1 writes into a local desc and the flags are read only on success.
    let usable = |a: &IDXGIAdapter1| unsafe { a.GetDesc1() }.map(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0).unwrap_or(false);
    if let Ok(f6) = factory.cast::<IDXGIFactory6>() {
        for i in 0..8 {
            // SAFETY: f6 is the live IDXGIFactory6 cast above; i and the preference are plain values; the adapter returned is owned by the match arm.
            match unsafe { f6.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) } {
                Ok(a) if usable(&a) => return Ok(a),
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }
    for i in 0..8 {
        // SAFETY: factory is the live factory created above; i is a plain index; the adapter returned is owned by the match arm.
        match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) if usable(&a) => return Ok(a),
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    Err(io::Error::new(io::ErrorKind::Unsupported, "no hay una GPU con controlador de video"))
}

// ------------------------------------------------------------------ frames and stages

/// How the fields of a frame come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldOrder {
    Progressive,
    TopFirst,
    BottomFirst,
}

impl FieldOrder {
    fn d3d(self) -> D3D11_VIDEO_FRAME_FORMAT {
        match self {
            FieldOrder::Progressive => D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            FieldOrder::TopFirst => D3D11_VIDEO_FRAME_FORMAT_INTERLACED_TOP_FIELD_FIRST,
            FieldOrder::BottomFirst => D3D11_VIDEO_FRAME_FORMAT_INTERLACED_BOTTOM_FIELD_FIRST,
        }
    }
}

/// A frame on the GPU. The texture belongs to the stage that produced it and is valid until its next
/// frame.
#[derive(Clone)]
pub struct GpuFrame {
    pub texture: ID3D11Texture2D,
    pub format: DXGI_FORMAT,
    pub width: u32,
    pub height: u32,
    pub fields: FieldOrder,
}

/// An enhancement stage: input texture → output texture, on the same GPU. Today it is
/// implemented by [`VideoProcessorStage`]; an ONNX super-resolution model (Windows ML) joins
/// as another implementation (ADR-0022).
pub trait EnhanceStage {
    /// Readable name, for the log.
    fn name(&self) -> String;
    fn process(&mut self, input: &GpuFrame) -> io::Result<GpuFrame>;
    /// `Some(accepted)` if the stage uses a vendor's super resolution.
    fn super_resolution_accepted(&self) -> Option<bool> {
        None
    }
    /// Effect of super resolution on the last frame, against common scaling
    /// ([`acervo_core::enhance::mean_abs_diff`]); `None` if the stage does not use it.
    fn super_resolution_effect(&mut self) -> Option<io::Result<f64>> {
        None
    }
}

/// Configuration of a video processor stage.
#[derive(Clone, Copy, Debug)]
pub struct VpConfig {
    pub in_width: u32,
    pub in_height: u32,
    pub in_format: DXGI_FORMAT,
    pub in_color: DXGI_COLOR_SPACE_TYPE,
    pub out_width: u32,
    pub out_height: u32,
    pub out_format: DXGI_FORMAT,
    pub out_color: DXGI_COLOR_SPACE_TYPE,
    pub fps: (u32, u32),
    pub deinterlace: bool,
    pub denoise: Denoise,
    /// `RtxVsr` or `IntelVsr` enable the vendor's extension; the rest, common scaling.
    pub super_resolution: Option<GpuVendor>,
}

/// What this driver's video processor offers for a configuration.
#[derive(Clone, Copy, Debug, Default)]
struct VpCaps {
    rate_index: u32,
    past_frames: u32,
    deinterlace: bool,
    adaptive: bool,
    denoise: Option<D3D11_VIDEO_PROCESSOR_FILTER_RANGE>,
}

fn enumerator(gpu: &Gpu, c: &VpConfig) -> io::Result<(ID3D11VideoProcessorEnumerator, VpCaps)> {
    let rate = DXGI_RATIONAL { Numerator: c.fps.0.max(1), Denominator: c.fps.1.max(1) };
    let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: if c.deinterlace {
            D3D11_VIDEO_FRAME_FORMAT_INTERLACED_TOP_FIELD_FIRST
        } else {
            D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE
        },
        InputFrameRate: rate,
        InputWidth: c.in_width,
        InputHeight: c.in_height,
        OutputFrameRate: rate,
        OutputWidth: c.out_width,
        OutputHeight: c.out_height,
        Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
    };
    // SAFETY: gpu.video_device is the live D3D11 video device; desc is a live struct borrowed for the call; the enumerator returned is owned by en.
    let en = d3d(unsafe { gpu.video_device.CreateVideoProcessorEnumerator(&desc) }, "procesador de video")?;
    let mut caps = D3D11_VIDEO_PROCESSOR_CAPS::default();
    // SAFETY: en is the live enumerator above; caps is a live out-struct that the call writes.
    d3d(unsafe { en.GetVideoProcessorCaps(&mut caps) }, "capacidades del procesador de video")?;
    for (fmt, flag, what) in [
        (c.in_format, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32, "entrada"),
        (c.out_format, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32, "salida"),
    ] {
        // SAFETY: en is the live enumerator; fmt is a plain format value; the result is read with unwrap_or.
        let support = unsafe { en.CheckVideoProcessorFormat(fmt) }.unwrap_or(0);
        if support & flag == 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("el procesador de video no acepta el formato de {what} {fmt:?}"),
            ));
        }
    }
    // The conversion index with the best deinterlacing.
    let mut out = VpCaps::default();
    let mut best = -1i32;
    for i in 0..caps.RateConversionCapsCount {
        let mut rc = D3D11_VIDEO_PROCESSOR_RATE_CONVERSION_CAPS::default();
        // SAFETY: en is the live enumerator; i is a plain index within the range the caps report; rc is a live out-struct.
        if unsafe { en.GetVideoProcessorRateConversionCaps(i, &mut rc) }.is_err() {
            continue;
        }
        let p = rc.ProcessorCaps;
        let score = if p & D3D11_VIDEO_PROCESSOR_PROCESSOR_CAPS_DEINTERLACE_MOTION_COMPENSATION.0 as u32 != 0 {
            4
        } else if p & D3D11_VIDEO_PROCESSOR_PROCESSOR_CAPS_DEINTERLACE_ADAPTIVE.0 as u32 != 0 {
            3
        } else if p & D3D11_VIDEO_PROCESSOR_PROCESSOR_CAPS_DEINTERLACE_BOB.0 as u32 != 0 {
            2
        } else if p & D3D11_VIDEO_PROCESSOR_PROCESSOR_CAPS_DEINTERLACE_BLEND.0 as u32 != 0 {
            1
        } else {
            0
        };
        if score > best {
            best = score;
            out = VpCaps { rate_index: i, past_frames: rc.PastFrames.min(4), deinterlace: score > 0, adaptive: score >= 3, denoise: None };
        }
    }
    if caps.FilterCaps & D3D11_VIDEO_PROCESSOR_FILTER_CAPS_NOISE_REDUCTION.0 as u32 != 0 {
        // SAFETY: en is the live enumerator; the filter is a constant; the range is read only when the call succeeded.
        out.denoise = unsafe { en.GetVideoProcessorFilterRange(D3D11_VIDEO_PROCESSOR_FILTER_NOISE_REDUCTION) }.ok();
    }
    Ok((en, out))
}

fn input_view(gpu: &Gpu, en: &ID3D11VideoProcessorEnumerator, tex: &ID3D11Texture2D) -> io::Result<ID3D11VideoProcessorInputView> {
    let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
    };
    let mut view = None;
    // SAFETY: gpu.video_device is live; tex is the texture borrowed for the call, en the live enumerator and desc a live struct; view is an out Option that the call fills in.
    d3d(unsafe { gpu.video_device.CreateVideoProcessorInputView(tex, en, &desc, Some(&mut view)) }, "vista de entrada")?;
    view.ok_or_else(|| io::Error::other("sin vista de entrada"))
}

fn output_view(gpu: &Gpu, en: &ID3D11VideoProcessorEnumerator, tex: &ID3D11Texture2D) -> io::Result<ID3D11VideoProcessorOutputView> {
    let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
    };
    let mut view = None;
    // SAFETY: gpu.video_device is live; tex is the texture borrowed for the call, en the live enumerator and desc a live struct; view is an out Option that the call fills in.
    d3d(unsafe { gpu.video_device.CreateVideoProcessorOutputView(tex, en, &desc, Some(&mut view)) }, "vista de salida")?;
    view.ok_or_else(|| io::Error::other("sin vista de salida"))
}

/// Enables or disables the vendor's super resolution on the processor. Returns whether the
/// driver accepted the extension.
fn set_super_resolution(gpu: &Gpu, vp: &ID3D11VideoProcessor, vendor: GpuVendor, enable: bool) -> bool {
    // SAFETY: vendor selects a vendor-specific extension; the NVIDIA and Intel branches pass pointers to locals whose sizes they state (ext, version, mode), and the processor vp is live for the call.
    unsafe {
        match vendor {
            GpuVendor::Nvidia => {
                let ext = NvidiaStreamExtension { version: NVIDIA_VSR_VERSION, method: NVIDIA_VSR_METHOD, enable: enable as u32 };
                let hr = gpu.video_context.VideoProcessorSetStreamExtension(
                    vp,
                    0,
                    &NVIDIA_PPE_GUID,
                    std::mem::size_of::<NvidiaStreamExtension>() as u32,
                    &ext as *const _ as *const core::ffi::c_void,
                );
                hr >= 0
            }
            GpuVendor::Intel => {
                let mut version = INTEL_VERSION_3;
                let mut mode = if enable { INTEL_MODE_PREPROC } else { 0 };
                let mut scaling = if enable { INTEL_SCALING_SUPER_RESOLUTION } else { 0 };
                let size = std::mem::size_of::<IntelVpeExtension>() as u32;
                let call = |function: u32, param: &mut u32, stream: bool| -> bool {
                    let ext = IntelVpeExtension { function, param: param as *mut u32 as *mut core::ffi::c_void };
                    let p = &ext as *const _ as *const core::ffi::c_void;
                    let hr = if stream {
                        gpu.video_context.VideoProcessorSetStreamExtension(vp, 0, &INTEL_VPE_GUID, size, p)
                    } else {
                        gpu.video_context.VideoProcessorSetOutputExtension(vp, &INTEL_VPE_GUID, size, p)
                    };
                    hr >= 0
                };
                call(INTEL_FN_VERSION, &mut version, false)
                    && call(INTEL_FN_MODE, &mut mode, false)
                    && call(INTEL_FN_SCALING, &mut scaling, true)
            }
            _ => false,
        }
    }
}

/// D3D11 video processor stage: deinterlaces (with the previous frames if the
/// driver uses them), reduces noise, converts color and scales, with the vendor's
/// super resolution if requested and the driver accepts it.
pub struct VideoProcessorStage {
    gpu: Gpu,
    config: VpConfig,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    caps: VpCaps,
    /// Own copies of the last input frames (the current one and the previous ones the
    /// deinterlacing asks for), with their views.
    ring: Vec<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    frames: u64,
    last_fields: FieldOrder,
    output: ID3D11Texture2D,
    output_view: ID3D11VideoProcessorOutputView,
    /// The driver accepted the super-resolution extension.
    pub super_resolution_accepted: bool,
    /// Twin processor without super resolution, to measure whether it acted (created when measuring).
    reference: Option<(ID3D11VideoProcessor, ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
}

impl VideoProcessorStage {
    pub fn new(gpu: &Gpu, config: VpConfig) -> io::Result<Self> {
        let (en, caps) = enumerator(gpu, &config)?;
        // SAFETY: gpu.video_device is live and en is the enumerator above; the processor returned is owned by the local processor.
        let processor = d3d(unsafe { gpu.video_device.CreateVideoProcessor(&en, caps.rate_index) }, "procesador de video")?;
        let output = gpu.gpu_texture(config.out_width, config.out_height, config.out_format)?;
        let output_view = output_view(gpu, &en, &output)?;
        let past = if config.deinterlace { caps.past_frames as usize } else { 0 };
        let mut ring = Vec::with_capacity(past + 1);
        for _ in 0..=past {
            let t = gpu.gpu_texture(config.in_width, config.in_height, config.in_format)?;
            let v = input_view(gpu, &en, &t)?;
            ring.push((t, v));
        }
        let mut stage = Self {
            gpu: gpu.clone(),
            config,
            enumerator: en,
            processor,
            caps,
            ring,
            frames: 0,
            last_fields: FieldOrder::Progressive,
            output,
            output_view,
            super_resolution_accepted: false,
            reference: None,
        };
        stage.configure(&stage.processor.clone(), true);
        if let Some(vendor) = config.super_resolution {
            stage.super_resolution_accepted = set_super_resolution(gpu, &stage.processor, vendor, true);
        }
        Ok(stage)
    }

    /// Rectangles, color, filters and automatic processing (off: only what was requested).
    fn configure(&self, vp: &ID3D11VideoProcessor, filters: bool) {
        let c = &self.config;
        let vc = &self.gpu.video_context;
        let src = RECT { left: 0, top: 0, right: c.in_width as i32, bottom: c.in_height as i32 };
        let dst = RECT { left: 0, top: 0, right: c.out_width as i32, bottom: c.out_height as i32 };
        // SAFETY: vc is the live video context and vp the processor created above; src and dst are live rectangles borrowed for the call.
        unsafe {
            vc.VideoProcessorSetStreamSourceRect(vp, 0, true, Some(&src));
            vc.VideoProcessorSetStreamDestRect(vp, 0, true, Some(&dst));
            vc.VideoProcessorSetOutputTargetRect(vp, true, Some(&dst));
            vc.VideoProcessorSetStreamAutoProcessingMode(vp, 0, false);
            vc.VideoProcessorSetStreamOutputRate(vp, 0, D3D11_VIDEO_PROCESSOR_OUTPUT_RATE_NORMAL, false, None);
            if let Ok(vc1) = vc.cast::<ID3D11VideoContext1>() {
                vc1.VideoProcessorSetStreamColorSpace1(vp, 0, c.in_color);
                vc1.VideoProcessorSetOutputColorSpace1(vp, c.out_color);
            }
            if filters {
                if let Some(range) = self.caps.denoise {
                    match filter_level(range.Minimum, range.Maximum, range.Default, c.denoise) {
                        Some(level) => vc.VideoProcessorSetStreamFilter(vp, 0, D3D11_VIDEO_PROCESSOR_FILTER_NOISE_REDUCTION, true, level),
                        None => vc.VideoProcessorSetStreamFilter(vp, 0, D3D11_VIDEO_PROCESSOR_FILTER_NOISE_REDUCTION, false, 0),
                    }
                }
            }
        }
    }

    fn blt(&self, vp: &ID3D11VideoProcessor, view: &ID3D11VideoProcessorOutputView, fields: FieldOrder) -> io::Result<()> {
        let n = self.ring.len();
        let cur = (self.frames as usize + n - 1) % n;
        // Previous frames available, from newest to oldest.
        let available = (self.frames as usize).saturating_sub(1).min(n - 1);
        let mut past: Vec<Option<ID3D11VideoProcessorInputView>> =
            (1..=available).map(|k| Some(self.ring[(cur + n - k) % n].1.clone())).collect();
        let deinterlace = self.config.deinterlace && fields != FieldOrder::Progressive;
        let format = if self.config.deinterlace || fields == FieldOrder::Progressive { fields } else { FieldOrder::Progressive };
        // SAFETY: self.gpu.video_context is live and vp is the processor owned by this struct; the format is a plain value.
        unsafe {
            self.gpu.video_context.VideoProcessorSetStreamFrameFormat(vp, 0, format.d3d());
        }
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: self.frames.saturating_sub(1) as u32,
            PastFrames: if deinterlace { past.len() as u32 } else { 0 },
            FutureFrames: 0,
            ppPastSurfaces: if deinterlace && !past.is_empty() { past.as_mut_ptr() } else { std::ptr::null_mut() },
            pInputSurface: std::mem::ManuallyDrop::new(Some(self.ring[cur].1.clone())),
            ..Default::default()
        };
        // SAFETY: vp and view are the live processor and output view owned by this struct; stream is a live struct whose pointers (past frames, input surface) stay alive until the call returns.
        let r = unsafe { self.gpu.video_context.VideoProcessorBlt(vp, view, 0, std::slice::from_ref(&stream)) };
        drop(std::mem::ManuallyDrop::into_inner(stream.pInputSurface));
        drop(past);
        d3d(r, "procesador de video")
    }

    /// Mean difference between the output of the last frame and that of an identical processor but without
    /// super resolution. Above [`ENGAGED_DIFF`], super resolution acted.
    fn measure(&mut self) -> io::Result<f64> {
        let fields = self.last_fields;
        if self.reference.is_none() {
            let vp = d3d(
                // SAFETY: self.enumerator is the live enumerator owned by the struct; the rate index comes from its caps and is a plain value.
                unsafe { self.gpu.video_device.CreateVideoProcessor(&self.enumerator, self.caps.rate_index) },
                "procesador de referencia",
            )?;
            let tex = self.gpu.gpu_texture(self.config.out_width, self.config.out_height, self.config.out_format)?;
            let view = output_view(&self.gpu, &self.enumerator, &tex)?;
            self.configure(&vp, true);
            self.reference = Some((vp, tex, view));
        }
        let (vp, tex, view) = self.reference.clone().expect("recién creado");
        self.blt(&vp, &view, fields)?;
        let a = read_texture(&self.gpu, &self.output)?;
        let b = read_texture(&self.gpu, &tex)?;
        Ok(mean_abs_diff(&a, &b))
    }
}

impl EnhanceStage for VideoProcessorStage {
    fn name(&self) -> String {
        let c = &self.config;
        format!("procesador de video {}x{} → {}x{}", c.in_width, c.in_height, c.out_width, c.out_height)
    }

    fn process(&mut self, input: &GpuFrame) -> io::Result<GpuFrame> {
        let n = self.ring.len();
        let slot = self.frames as usize % n;
        // SAFETY: self.ring[slot] and input.texture are live textures on the same device; slot is inside the ring, checked by its owner.
        unsafe { self.gpu.context.CopyResource(&self.ring[slot].0, &input.texture) };
        self.frames += 1;
        self.last_fields = input.fields;
        self.blt(&self.processor.clone(), &self.output_view.clone(), input.fields)?;
        Ok(GpuFrame {
            texture: self.output.clone(),
            format: self.config.out_format,
            width: self.config.out_width,
            height: self.config.out_height,
            fields: FieldOrder::Progressive,
        })
    }

    fn super_resolution_accepted(&self) -> Option<bool> {
        self.config.super_resolution.map(|_| self.super_resolution_accepted)
    }

    fn super_resolution_effect(&mut self) -> Option<io::Result<f64>> {
        (self.config.super_resolution.is_some() && self.super_resolution_accepted).then(|| self.measure())
    }
}

// ------------------------------------------------------------------ uploading and downloading frames

/// Uploads packed NV12 frames to a GPU texture.
struct Uploader {
    staging: ID3D11Texture2D,
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

impl Uploader {
    fn new(gpu: &Gpu, width: u32, height: u32) -> io::Result<Self> {
        Ok(Self {
            staging: gpu.texture(width, height, DXGI_FORMAT_NV12, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_WRITE.0 as u32)?,
            texture: gpu.gpu_texture(width, height, DXGI_FORMAT_NV12)?,
            width,
            height,
        })
    }

    fn upload(&self, gpu: &Gpu, nv12: &[u8], fields: FieldOrder) -> io::Result<GpuFrame> {
        let (w, h) = (self.width as usize, self.height as usize);
        if nv12.len() < w * h * 3 / 2 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "cuadro de tamaño inesperado"));
        }
        // SAFETY: self.staging is a live staging texture; m is a live D3D11_MAPPED_SUBRESOURCE written by Map; the mapped pointer is used only until Unmap.
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            d3d(gpu.context.Map(&self.staging, 0, D3D11_MAP_WRITE, 0, Some(&mut m)), "subir el cuadro")?;
            let pitch = m.RowPitch as usize;
            let base = m.pData as *mut u8;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(nv12.as_ptr().add(y * w), base.add(y * pitch), w);
            }
            let uv = base.add(pitch * h);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(nv12.as_ptr().add(w * h + y * w), uv.add(y * pitch), w);
            }
            gpu.context.Unmap(&self.staging, 0);
            gpu.context.CopyResource(&self.texture, &self.staging);
        }
        Ok(GpuFrame { texture: self.texture.clone(), format: DXGI_FORMAT_NV12, width: self.width, height: self.height, fields })
    }
}

/// Downloads a texture (NV12 or 4 bytes per pixel) to memory, packed (stride = width).
pub fn read_texture(gpu: &Gpu, tex: &ID3D11Texture2D) -> io::Result<Vec<u8>> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: tex is a live texture; desc is a live out-struct written by GetDesc.
    unsafe { tex.GetDesc(&mut desc) };
    let staging = gpu.texture(desc.Width, desc.Height, desc.Format, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;
    read_through(gpu, tex, &staging, &desc)
}

fn read_through(gpu: &Gpu, tex: &ID3D11Texture2D, staging: &ID3D11Texture2D, desc: &D3D11_TEXTURE2D_DESC) -> io::Result<Vec<u8>> {
    let (w, h) = (desc.Width as usize, desc.Height as usize);
    let nv12 = desc.Format == DXGI_FORMAT_NV12;
    let row = if nv12 { w } else { w * 4 };
    let rows = if nv12 { h + h / 2 } else { h };
    let mut out = Vec::with_capacity(row * rows);
    // SAFETY: staging and tex are live textures on the same device; CopyResource runs before Map; base is the non-null mapped address and pitch >= row, so every row read below lies inside the mapping, and the rows are read only before the Unmap on the last line.
    unsafe {
        gpu.context.CopyResource(staging, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        d3d(gpu.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m)), "bajar el cuadro")?;
        let pitch = m.RowPitch as usize;
        let base = m.pData as *const u8;
        // Map succeeded, so the mapping is released on every path, also when it has no usable address.
        if base.is_null() || pitch < row {
            gpu.context.Unmap(staging, 0);
            return Err(io::Error::new(io::ErrorKind::InvalidData, "la textura no tiene memoria accesible"));
        }
        for y in 0..rows {
            out.extend_from_slice(std::slice::from_raw_parts(base.add(y * pitch), row));
        }
        gpu.context.Unmap(staging, 0);
    }
    Ok(out)
}

/// Downloads NV12 frames of the output size with a reused intermediate texture.
struct Readback {
    staging: ID3D11Texture2D,
    desc: D3D11_TEXTURE2D_DESC,
}

impl Readback {
    fn new(gpu: &Gpu, width: u32, height: u32) -> io::Result<Self> {
        let staging = gpu.texture(width, height, DXGI_FORMAT_NV12, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: staging is a live texture; desc is a live out-struct written by GetDesc.
        unsafe { staging.GetDesc(&mut desc) };
        Ok(Self { staging, desc })
    }

    fn read(&self, gpu: &Gpu, frame: &GpuFrame) -> io::Result<Vec<u8>> {
        read_through(gpu, &frame.texture, &self.staging, &self.desc)
    }
}

// ------------------------------------------------------------------ capabilities

fn hevc_encoder_available() -> bool {
    // SAFETY: info is a live struct and list is an out-pointer written by MFTEnumEx; each entry is released once, then the list is freed with CoTaskMemFree.
    unsafe {
        let info = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_HEVC };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        if MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(&info), &mut list, &mut n).is_err() {
            return false;
        }
        for i in 0..n as usize {
            drop(std::ptr::read(list.add(i)));
        }
        if !list.is_null() {
            windows::Win32::System::Com::CoTaskMemFree(Some(list as *const core::ffi::c_void));
        }
        n > 0
    }
}

fn caps_now() -> io::Result<EnhanceCaps> {
    let _mf = MfSession::start()?;
    let mut out = EnhanceCaps { hevc_encoder: hevc_encoder_available(), ..Default::default() };
    let gpu = match Gpu::new() {
        Ok(g) => g,
        Err(_) => return Ok(out),
    };
    out.gpu = gpu.name.clone();
    out.vendor = Some(gpu.vendor);
    // A typical case: interlaced SD enlarged to 1080p.
    let config = VpConfig {
        in_width: 720,
        in_height: 576,
        in_format: DXGI_FORMAT_NV12,
        in_color: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
        out_width: 1440,
        out_height: 1080,
        out_format: STAGE_FORMAT,
        out_color: STAGE_COLOR,
        fps: (25, 1),
        deinterlace: true,
        denoise: Denoise::Off,
        super_resolution: matches!(gpu.vendor, GpuVendor::Nvidia | GpuVendor::Intel).then_some(gpu.vendor),
    };
    let Ok(stage) = VideoProcessorStage::new(&gpu, config) else { return Ok(out) };
    out.video_processor = true;
    out.deinterlace = stage.caps.deinterlace;
    out.deinterlace_adaptive = stage.caps.adaptive;
    out.denoise = stage.caps.denoise.is_some();
    out.rtx_vsr = gpu.vendor == GpuVendor::Nvidia && stage.super_resolution_accepted;
    out.intel_vsr = gpu.vendor == GpuVendor::Intel && stage.super_resolution_accepted;
    Ok(out)
}

/// What this machine can do to enhance videos. It never takes more than 20 s.
pub fn capabilities() -> io::Result<EnhanceCaps> {
    with_timeout(Duration::from_secs(20), "capacidades-video", caps_now)
}

// ------------------------------------------------------------------ probing the original

fn interlace_of(mode: u32) -> Interlace {
    let m = MFVideoInterlaceMode(mode as i32);
    if m == MFVideoInterlace_Progressive {
        Interlace::Progressive
    } else if m == MFVideoInterlace_FieldInterleavedUpperFirst || m == MFVideoInterlace_FieldSingleUpper {
        Interlace::TopFirst
    } else if m == MFVideoInterlace_FieldInterleavedLowerFirst || m == MFVideoInterlace_FieldSingleLower {
        Interlace::BottomFirst
    } else if m == MFVideoInterlace_MixedInterlaceOrProgressive {
        Interlace::Mixed
    } else {
        Interlace::Unknown
    }
}

fn probe_now(path: &Path) -> io::Result<EnhanceSource> {
    let _mf = MfSession::start()?;
    let reader = open_reader(path, None)?;
    let (v, a) = find_streams(&reader);
    let v = v.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "el archivo no tiene pista de video"))?;
    // SAFETY: reader is the live source reader of this function; the media type returned is owned by t.
    let t = unsafe { reader.GetNativeMediaType(v, 0) }.map_err(to_io)?;
    // SAFETY: t is the live media type obtained just above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (w, h) = hi_lo(unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0));
    // SAFETY: t is the live media type obtained just above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (pn, pd) = hi_lo(unsafe { t.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO) }.unwrap_or(pack(1, 1)));
    // SAFETY: t is the live media type obtained just above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (fps_num, fps_den) = match hi_lo(unsafe { t.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(0)) {
        (n, d) if n > 0 && d > 0 && (n as f64 / d as f64) <= 240.0 => (n, d),
        _ => (30, 1),
    };
    Ok(EnhanceSource {
        width: w,
        height: h,
        par_num: pn,
        par_den: pd,
        rotation: rotation_of(&t),
        fps_num,
        fps_den,
        // SAFETY: t is the live media type obtained just above; the key is a static UINT32 attribute and unwrap_or covers failure.
        interlace: interlace_of(unsafe { t.GetUINT32(&MF_MT_INTERLACE_MODE) }.unwrap_or(0)),
        duration_100ns: duration_of(&reader),
        has_audio: a.is_some(),
    })
}

/// What needs to be known about the original to plan the enhancement. It never takes more than `timeout`.
pub fn probe_source(path: &Path, timeout: Duration) -> io::Result<EnhanceSource> {
    let p = path.to_path_buf();
    with_timeout(timeout, "sondeo-mejora", move || probe_now(&p))
}

// ------------------------------------------------------------------ conversion

/// Format and color space of the main stage's output. Direct NV12: the
/// encoder takes it as is and RTX super resolution also acts with NV12 output
/// (measured in the integration test).
const STAGE_FORMAT: DXGI_FORMAT = DXGI_FORMAT_NV12;
const STAGE_COLOR: DXGI_COLOR_SPACE_TYPE = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;

/// Conversion options (in addition to the plan).
#[derive(Clone, Copy, Debug)]
pub struct EnhanceRunOptions {
    pub hardware_encoder: bool,
    pub stall_timeout: Duration,
    pub low_priority: bool,
}

impl Default for EnhanceRunOptions {
    fn default() -> Self {
        Self { hardware_encoder: true, stall_timeout: STALL_TIMEOUT, low_priority: false }
    }
}

/// Result of enhancing a video.
#[derive(Clone, Debug, PartialEq)]
pub struct EnhanceReport {
    pub width: u32,
    pub height: u32,
    pub duration_100ns: u64,
    pub frames: u64,
    pub has_audio: bool,
    pub codec: OutputCodec,
    pub hardware_encoder: bool,
    /// Scaler actually used (if the driver rejected the extension, `Standard`).
    pub upscaler: Upscaler,
    /// Mean difference against common scaling, measured on one frame (`None` if super
    /// resolution was not used). Above [`ENGAGED_DIFF`] it is considered to have acted.
    pub super_resolution_effect: Option<f64>,
    pub deinterlaced: bool,
    pub gpu: String,
}

impl EnhanceReport {
    /// The vendor's super resolution really acted (the effect was measured on one frame).
    pub fn super_resolution_engaged(&self) -> bool {
        self.super_resolution_effect.is_some_and(|d| d > ENGAGED_DIFF)
    }
}

struct Failure {
    setup: bool,
    error: io::Error,
}

fn setup<T>(r: windows::core::Result<T>, what: &str) -> Result<T, Failure> {
    r.map_err(|e| Failure { setup: true, error: io::Error::other(format!("{what}: {}", to_io(e))) })
}

fn streaming<T>(r: windows::core::Result<T>, what: &str) -> Result<T, Failure> {
    r.map_err(|e| Failure { setup: false, error: io::Error::new(io::ErrorKind::InvalidData, format!("{what}: {}", to_io(e))) })
}

fn fatal(e: io::Error) -> Failure {
    Failure { setup: false, error: e }
}

struct Source {
    reader: IMFSourceReader,
    v_index: u32,
    a_index: Option<u32>,
    /// Decoded size (already upright) and suggested stride.
    width: u32,
    height: u32,
    stride: u32,
    fps: (u32, u32),
    interlace: Interlace,
    duration: u64,
    audio_in: Option<IMFMediaType>,
}

/// Reader: NV12 at the encoded size (already rotated; even sides), without scaling or deinterlacing
/// (the enhancement stage does that). PCM audio like the compatible copy.
fn open_source(src: &Path, want_audio: bool) -> Result<Source, Failure> {
    let attrs = setup(attributes(2), "atributos del lector")?;
    // SAFETY: attrs is the live attribute object owned by the caller; the key is a static GUID and the value a plain u32.
    setup(unsafe { attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1) }, "procesador de video")?;
    let reader = open_reader(src, Some(&attrs)).map_err(fatal)?;
    let (v, a) = find_streams(&reader);
    let v_index = v.ok_or_else(|| fatal(io::Error::new(io::ErrorKind::InvalidData, "el archivo no tiene pista de video")))?;
    // SAFETY: reader is the live source reader of this function; the stream selection takes plain values and the results are checked or propagated.
    unsafe {
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        setup(reader.SetStreamSelection(v_index, true), "pista de video")?;
    }
    // SAFETY: reader is the live source reader of this function; v_index comes from the stream scan above; the media type returned is owned by native.
    let native = setup(unsafe { reader.GetNativeMediaType(v_index, 0) }, "tipo de video")?;
    // SAFETY: native is the live media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (w, h) = hi_lo(unsafe { native.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0));
    if w < 2 || h < 2 || w > 8192 || h > 8192 {
        return Err(fatal(io::Error::new(io::ErrorKind::InvalidData, "el video no declara un tamaño válido")));
    }
    // SAFETY: native is the live media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (pn, pd) = hi_lo(unsafe { native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO) }.unwrap_or(pack(1, 1)));
    // SAFETY: native is the live media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let fps = match hi_lo(unsafe { native.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(0)) {
        (n, d) if n > 0 && d > 0 && (n as f64 / d as f64) <= 240.0 => (n, d),
        _ => (30, 1),
    };
    let rotation = rotation_of(&native);
    // SAFETY: native is the live media type obtained above; the key is a static UINT32 attribute and unwrap_or covers failure.
    let mode = unsafe { native.GetUINT32(&MF_MT_INTERLACE_MODE) }.unwrap_or(MFVideoInterlace_Progressive.0 as u32);
    let interlace = interlace_of(mode);
    let (rw, rh, rpn, rpd) = if rotation % 180 == 90 { (h, w, pd, pn) } else { (w, h, pn, pd) };
    let (tw, th) = (rw & !1, rh & !1);
    let out = setup(
        (|| -> windows::core::Result<IMFMediaType> {
            // SAFETY: the NV12 media type is built in the block below and owned by it; each call uses a static key and a plain value, and the result is propagated with ?.
            unsafe {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(tw, th))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps.0, fps.1))?;
                // Same pixel aspect ratio as the original: the reader does not correct
                // the aspect (the stage does when scaling).
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(rpn.max(1), rpd.max(1)))?;
                // Same interlacing: the fields arrive intact at the enhancement stage.
                t.SetUINT32(&MF_MT_INTERLACE_MODE, mode)?;
                t.SetUINT32(&MF_MT_VIDEO_ROTATION, 0)?;
                Ok(t)
            }
        })(),
        "tipo de salida de video",
    )?;
    // SAFETY: reader is the live source reader of this function; out is the owned media type built above, passed by reference for the call.
    unsafe { reader.SetCurrentMediaType(v_index, None, &out) }.map_err(|e| {
        fatal(io::Error::new(io::ErrorKind::Unsupported, format!("Windows no tiene un decodificador para este video: {}", to_io(e))))
    })?;
    // SAFETY: reader is the live source reader of this function; the current media type returned is owned by cur.
    let cur = setup(unsafe { reader.GetCurrentMediaType(v_index) }, "tipo de video actual")?;
    // SAFETY: cur is the live current media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
    let (dw, dh) = hi_lo(unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(pack(tw, th)));
    // SAFETY: cur is the live current media type obtained above; the key is a static UINT32 attribute and unwrap_or covers failure.
    let stride = (unsafe { cur.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.unwrap_or(dw) as i32).unsigned_abs();

    let mut a_index = None;
    let mut audio_in = None;
    if let (Some(ai), true) = (a, want_audio) {
        // SAFETY: reader is the live source reader of this function; ai is an audio stream index found above; the media type returned is owned by native.
        let native = unsafe { reader.GetNativeMediaType(ai, 0) }.ok();
        // SAFETY: native is the live media type obtained above (if any); the key is a static UINT32 attribute and the value is read only on success.
        let rate = native.as_ref().and_then(|t| unsafe { t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.ok()).unwrap_or(48_000);
        // SAFETY: native is the live media type obtained above (if any); the key is a static UINT32 attribute and the value is read only on success.
        let ch = native.as_ref().and_then(|t| unsafe { t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.ok()).unwrap_or(2);
        let rate = if rate == 44_100 || rate == 48_000 { rate } else { 48_000 };
        let ch = if ch == 1 { 1 } else { 2 };
        // SAFETY: the stream selection is changed on the reader owned by this function; the result is ignored because the audio stream is optional.
        unsafe {
            let _ = reader.SetStreamSelection(ai, true);
        }
        for (r, c) in [(rate, ch), (48_000, 2), (44_100, 2)] {
            // SAFETY: the media type t comes from pcm_type and is borrowed for the call; reader is the live source reader of this function; the result is checked with is_ok.
            let ok = pcm_type(r, c).and_then(|t| unsafe { reader.SetCurrentMediaType(ai, None, &t) });
            if ok.is_ok() {
                // SAFETY: reader is the live source reader; the media type returned is owned by t and kept only if the call succeeded.
                if let Ok(t) = unsafe { reader.GetCurrentMediaType(ai) } {
                    a_index = Some(ai);
                    audio_in = Some(t);
                    break;
                }
            }
        }
        if a_index.is_none() {
            // SAFETY: the stream selection is changed on the reader owned by this function; the result is ignored because the audio stream is optional.
            unsafe {
                let _ = reader.SetStreamSelection(ai, false);
            }
        }
    }
    Ok(Source { duration: duration_of(&reader), reader, v_index, a_index, width: dw, height: dh, stride, fps, interlace, audio_in })
}

fn color_attrs(t: &IMFMediaType) -> windows::core::Result<()> {
    // SAFETY: t is the borrowed media type parameter, alive for the call; the keys are static GUIDs and the values are plain constants, and each result is propagated with ?.
    unsafe {
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(())
    }
}

struct Writer {
    writer: IMFSinkWriter,
    file: IMFByteStream,
    video: u32,
    audio: Option<u32>,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: the byte stream is owned by Writer and closed once, in Drop, before the writer's other interfaces are released.
        unsafe {
            let _ = self.file.Close();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_writer(
    dst: &Path,
    w: u32,
    h: u32,
    fps: (u32, u32),
    codec: OutputCodec,
    bitrate: u32,
    audio_in: Option<&IMFMediaType>,
    hardware: bool,
) -> Result<Writer, Failure> {
    let attrs = setup(attributes(3), "atributos del escritor")?;
    // SAFETY: attrs is a live attribute object owned by make_writer; the keys are static GUIDs and the values are plain.
    unsafe {
        setup(attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4), "contenedor MP4")?;
        setup(attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32), "hardware")?;
    }
    let url = windows::core::HSTRING::from(dst.as_os_str());
    let file = setup(
        // SAFETY: url is a live HSTRING of the destination path and MFCreateFile only reads the flags; the returned byte stream is owned by the caller.
        unsafe { MFCreateFile(MF_ACCESSMODE_READWRITE, MF_OPENMODE_FAIL_IF_EXIST, MF_FILEFLAGS_NONE, &url) },
        "no se pudo crear el archivo",
    )?;
    // SAFETY: url is the destination HSTRING; file and attrs are live objects borrowed for the call; the returned sink writer is owned by the caller.
    let writer = setup(unsafe { MFCreateSinkWriterFromURL(None, &file, &attrs) }, "no se pudo crear el archivo")?;
    let (subtype, profile) = match codec {
        OutputCodec::H264 => (MFVideoFormat_H264, eAVEncH264VProfile_High.0 as u32),
        OutputCodec::Hevc => (MFVideoFormat_HEVC, eAVEncH265VProfile_Main_420_8.0 as u32),
    };
    let out = setup(video_type(&subtype, w, h, fps), "tipo de video")?;
    // SAFETY: out is the live output media type built above; the key is a static UINT32 and bitrate is a plain value.
    setup(unsafe { out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate) }, "tasa de bits")?;
    // SAFETY: out is the live output media type built above; the key is a static UINT32 and profile is a plain value.
    setup(unsafe { out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile) }, "perfil")?;
    setup(color_attrs(&out), "color")?;
    // SAFETY: writer is the live sink writer of this function; out is a live media type passed by reference; the returned stream index is owned by the caller.
    let video = setup(unsafe { writer.AddStream(&out) }, "pista de video")?;
    let input = setup(video_type(&MFVideoFormat_NV12, w, h, fps), "tipo NV12")?;
    // SAFETY: input is the live NV12 media type built above; the key is a static UINT32 and w is a plain value.
    setup(unsafe { input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w) }, "paso")?;
    setup(color_attrs(&input), "color")?;
    // SAFETY: writer is the live sink writer; the input media type is live for the call; the result is propagated with ?.
    setup(unsafe { writer.SetInputMediaType(video, &input, None) }, "codificador de video")?;
    let mut audio = None;
    if let Some(ain) = audio_in {
        // SAFETY: ain is the live audio media type from the reader; the key is a static UINT32 and the value is read only on success.
        let rate = unsafe { ain.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(48_000);
        // SAFETY: ain is the live audio media type from the reader; the key is a static UINT32 and the value is read only on success.
        let ch = unsafe { ain.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(2);
        let aac = setup(
            (|| -> windows::core::Result<IMFMediaType> {
                // SAFETY: the AAC media type is built in the block below and owned by it; each call uses a static key and a plain value, and the result is propagated with ?.
                unsafe {
                    let t = MFCreateMediaType()?;
                    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                    t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                    t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch)?;
                    t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, if ch == 1 { 12_000 } else { 16_000 })?;
                    t.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                    Ok(t)
                }
            })(),
            "tipo AAC",
        )?;
        // SAFETY: writer is the live sink writer; aac is the live output type built above and is passed by reference for the call; the stream index is owned by the caller.
        let a = setup(unsafe { writer.AddStream(&aac) }, "pista AAC")?;
        // SAFETY: writer is the live sink writer; ain is the live audio input type borrowed for the call.
        setup(unsafe { writer.SetInputMediaType(a, ain, None) }, "codificador AAC")?;
        audio = Some(a);
    }
    // SAFETY: writer is the live sink writer of this function; BeginWriting takes no pointers and the result is propagated with ?.
    setup(unsafe { writer.BeginWriting() }, "inicio de la escritura")?;
    Ok(Writer { writer, file, video, audio })
}

fn sample_nv12(sample: &IMFSample, w: u32, h: u32, stride: u32) -> Result<Vec<u8>, Failure> {
    // SAFETY: sample is a live IMFSample borrowed from the caller; the contiguous buffer returned is owned by this function and released when it goes out of scope.
    let buf = streaming(unsafe { sample.ConvertToContiguousBuffer() }, "cuadro")?;
    // SAFETY: ptr and len are out-parameters of Lock on the buffer above; the slice built from them is used only before the matching Unlock.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        streaming(buf.Lock(&mut ptr, None, Some(&mut len)), "cuadro")?;
        let locked = with_locked(ptr, len, |data| {
            nv12_layout(data.len(), w as usize, h as usize, stride as usize)
                .map(|(s, uv)| compact_nv12(data, w as usize, h as usize, s, uv))
        });
        let _ = buf.Unlock();
        let out = locked.map_err(fatal)?;
        out.ok_or_else(|| fatal(io::Error::new(io::ErrorKind::InvalidData, "cuadro de tamaño inesperado")))
    }
}

/// Field order of a frame: what the sample says or, if it does not say, the type.
fn fields_of(sample: &IMFSample, default: Interlace) -> FieldOrder {
    // SAFETY: sample is a live IMFSample borrowed from the caller; GetUINT32 writes into a plain value and the result is turned into an Option with .ok().
    let interlaced = unsafe { sample.GetUINT32(&MFSampleExtension_Interlaced) }.ok();
    // SAFETY: sample is a live IMFSample borrowed from the caller; GetUINT32 writes into a plain value and the result is turned into an Option with .ok().
    let bottom = unsafe { sample.GetUINT32(&MFSampleExtension_BottomFieldFirst) }.ok();
    match (interlaced, default) {
        (Some(0), _) => FieldOrder::Progressive,
        (Some(_), _) => {
            if bottom == Some(1) || (bottom.is_none() && default == Interlace::BottomFirst) {
                FieldOrder::BottomFirst
            } else {
                FieldOrder::TopFirst
            }
        }
        (None, Interlace::TopFirst) => FieldOrder::TopFirst,
        (None, Interlace::BottomFirst) => FieldOrder::BottomFirst,
        (None, _) => FieldOrder::Progressive,
    }
}

/// Builds the plan's chain of stages. The first receives the reader's frames (BT.601 if
/// SD, BT.709 otherwise); the following ones, the previous one's NV12 BT.709 output.
fn build_chain(gpu: &Gpu, plan: &EnhancePlan, s: &Source) -> io::Result<Vec<Box<dyn EnhanceStage>>> {
    let sd = s.height.min(s.width) <= 576;
    let mut input =
        (s.width, s.height, if sd { DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601 } else { DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709 });
    let mut chain: Vec<Box<dyn EnhanceStage>> = Vec::new();
    for stage in &plan.stages {
        match stage {
            Stage::VideoProcessor { deinterlace, denoise, upscaler, width, height } => {
                let vendor = match upscaler {
                    Upscaler::RtxVsr if gpu.vendor == GpuVendor::Nvidia => Some(GpuVendor::Nvidia),
                    Upscaler::IntelVsr if gpu.vendor == GpuVendor::Intel => Some(GpuVendor::Intel),
                    _ => None,
                };
                let config = VpConfig {
                    in_width: input.0,
                    in_height: input.1,
                    in_format: DXGI_FORMAT_NV12,
                    in_color: input.2,
                    out_width: *width,
                    out_height: *height,
                    out_format: STAGE_FORMAT,
                    out_color: STAGE_COLOR,
                    fps: s.fps,
                    deinterlace: *deinterlace,
                    denoise: *denoise,
                    super_resolution: vendor,
                };
                chain.push(Box::new(VideoProcessorStage::new(gpu, config)?));
                input = (*width, *height, STAGE_COLOR);
            }
            Stage::Model { name, .. } => {
                // Place of the ONNX model (ADR-0022): there is no implementation yet.
                return Err(io::Error::new(io::ErrorKind::Unsupported, format!("el modelo {name} todavía no está disponible")));
            }
        }
    }
    if input.0 != plan.width || input.1 != plan.height {
        return Err(io::Error::other("la cadena de mejora no termina en el tamaño de salida"));
    }
    Ok(chain)
}

fn interrupted() -> Failure {
    fatal(io::Error::new(io::ErrorKind::Interrupted, "mejora cancelada"))
}

/// Frames on which the effect of super resolution is measured: the third (lets the
/// driver settle) and then one every `MEASURE_EVERY`. The largest is reported: a black or flat frame
/// gives 0 even if it acts, and the driver applies it to a single video at a time (if another app or the
/// viewer uses it, it may be missing for a while).
const MEASURE_FIRST: u64 = 3;
const MEASURE_EVERY: u64 = 300;

fn measure_now(frame: u64) -> bool {
    frame == MEASURE_FIRST || (frame > MEASURE_FIRST && frame.is_multiple_of(MEASURE_EVERY))
}

#[allow(clippy::too_many_arguments)]
fn run(
    src: &Path,
    dst: &Path,
    plan: &EnhancePlan,
    hardware: bool,
    codec: OutputCodec,
    want_audio: bool,
    cancel: &AtomicBool,
    tick: &dyn Fn(f64),
) -> Result<EnhanceReport, Failure> {
    let s = open_source(src, want_audio)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(interrupted());
    }
    let gpu = Gpu::new().map_err(|e| Failure { setup: false, error: e })?;
    let mut stages = build_chain(&gpu, plan, &s).map_err(fatal)?;
    // Scaler actually used: if the driver rejected the extension, the common one.
    let accepted = stages.iter().filter_map(|st| st.super_resolution_accepted()).any(|a| a);
    let upscaler = match &plan.upscaler {
        Upscaler::RtxVsr | Upscaler::IntelVsr if !accepted => Upscaler::Standard,
        u => u.clone(),
    };
    let measure = matches!(upscaler, Upscaler::RtxVsr | Upscaler::IntelVsr);
    let uploader = Uploader::new(&gpu, s.width, s.height).map_err(fatal)?;
    let readback = Readback::new(&gpu, plan.width, plan.height).map_err(fatal)?;
    let w = make_writer(dst, plan.width, plan.height, s.fps, codec, plan.bitrate, s.audio_in.as_ref(), hardware)?;

    let frame_100ns = (10_000_000u64 * s.fps.1 as u64 / s.fps.0.max(1) as u64) as i64;
    let mut base: Option<i64> = None;
    let mut video_done = false;
    let mut audio_done = w.audio.is_none();
    let mut frames = 0u64;
    let mut effect = None;
    let mut deinterlaced = false;
    let mut done_frac = 0.0f64;
    while !(video_done && audio_done) {
        if cancel.load(Ordering::Relaxed) {
            return Err(interrupted());
        }
        let (mut index, mut flags, mut ts) = (0u32, 0u32, 0i64);
        let mut sample: Option<IMFSample> = None;
        streaming(
            // SAFETY: s.reader is the live source reader; index, flags and ts are out-parameters owned by this function; the sample is taken only if the call succeeded.
            unsafe {
                s.reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut index),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )
            },
            "lectura del video",
        )?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(fatal(io::Error::new(io::ErrorKind::InvalidData, "el video está dañado")));
        }
        let is_video = index == s.v_index;
        let out_stream = if is_video {
            Some(w.video)
        } else if Some(index) == s.a_index {
            w.audio
        } else {
            None
        };
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 && is_video {
            // SAFETY: s.reader is the live source reader of this function; index comes from the read above; the media type returned is owned by cur.
            let cur = streaming(unsafe { s.reader.GetCurrentMediaType(index) }, "tipo de video")?;
            // SAFETY: cur is the live current media type obtained above; the key is a static UINT64 attribute and unwrap_or covers failure.
            if hi_lo(unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0)) != (s.width, s.height) {
                return Err(fatal(io::Error::new(io::ErrorKind::Unsupported, "el video cambia de tamaño a mitad")));
            }
        }
        if let (Some(smp), Some(out)) = (sample, out_stream) {
            // SAFETY: smp is the live sample borrowed from the caller; GetSampleTime writes into a plain value and unwrap_or covers failure.
            let t = unsafe { smp.GetSampleTime() }.unwrap_or(ts);
            let b = *base.get_or_insert(t);
            let rel = (t - b).max(0);
            if is_video {
                // SAFETY: smp is the live sample borrowed from the caller; GetSampleDuration writes into a plain value and the result is filtered before use.
                let d = unsafe { smp.GetSampleDuration() }.ok().filter(|d| *d > 0).unwrap_or(frame_100ns);
                let fields = fields_of(&smp, s.interlace);
                deinterlaced |= plan.deinterlace && fields != FieldOrder::Progressive;
                let bytes = sample_nv12(&smp, s.width, s.height, s.stride)?;
                let mut frame = uploader.upload(&gpu, &bytes, fields).map_err(fatal)?;
                for st in stages.iter_mut() {
                    frame = st.process(&frame).map_err(fatal)?;
                }
                let pixels = readback.read(&gpu, &frame).map_err(fatal)?;
                if measure && measure_now(frames + 1) {
                    if let Some(d) = stages.iter_mut().find_map(|st| st.super_resolution_effect()).and_then(|r| r.ok()) {
                        effect = Some(effect.map_or(d, |e: f64| e.max(d)));
                    }
                }
                let ns = streaming(nv12_sample(&pixels, rel, d), "cuadro")?;
                // SAFETY: w.writer is the live sink writer and ns the sample built above, both borrowed for the call; the result is mapped to a Failure.
                unsafe { w.writer.WriteSample(out, &ns) }.map_err(|e| Failure {
                    setup: frames == 0,
                    error: io::Error::new(io::ErrorKind::InvalidData, format!("codificación de video: {}", to_io(e))),
                })?;
                frames += 1;
            } else {
                // SAFETY: smp is the live sample borrowed from the caller; SetSampleTime takes a plain value and the result is propagated with ?.
                streaming(unsafe { smp.SetSampleTime(rel) }, "audio")?;
                // SAFETY: w.writer is the live sink writer and smp the live audio sample borrowed for the call; the result is propagated with ?.
                streaming(unsafe { w.writer.WriteSample(out, &smp) }, "codificación AAC")?;
            }
            if s.duration > 0 {
                // Audio and video are interleaved: progress is that of the most advanced one.
                done_frac = done_frac.max((rel as f64 / s.duration as f64).clamp(0.0, 0.99));
                tick(done_frac);
            } else {
                tick(-1.0);
            }
        } else if flags & MF_SOURCE_READERF_STREAMTICK.0 as u32 != 0 {
            if let (Some(out), Some(b)) = (out_stream, base) {
                // SAFETY: w.writer is the live sink writer; SendStreamTick takes plain values and its result is ignored because the tick is advisory.
                let _ = unsafe { w.writer.SendStreamTick(out, (ts - b).max(0)) };
            }
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            if is_video {
                video_done = true;
            } else if Some(index) == s.a_index {
                audio_done = true;
            }
        }
    }
    if frames == 0 {
        return Err(fatal(io::Error::new(io::ErrorKind::InvalidData, "el video no tiene cuadros legibles")));
    }
    // SAFETY: w.writer is the live sink writer of this function; Finalize takes no pointers and the result is propagated with ?.
    streaming(unsafe { w.writer.Finalize() }, "cierre del archivo")?;
    let has_audio = w.audio.is_some();
    drop(w);
    Ok(EnhanceReport {
        width: plan.width,
        height: plan.height,
        duration_100ns: s.duration,
        frames,
        has_audio,
        codec,
        hardware_encoder: hardware,
        upscaler,
        super_resolution_effect: effect,
        deinterlaced,
        gpu: gpu.name.clone(),
    })
}

fn enhance_now(
    src: &Path,
    dst: &Path,
    plan: &EnhancePlan,
    opts: EnhanceRunOptions,
    cancel: &AtomicBool,
    tick: &dyn Fn(f64),
) -> io::Result<EnhanceReport> {
    let _mf = MfSession::start()?;
    // Attempts: codec requested by hardware, by software, H.264 if it was HEVC, and without audio.
    let mut attempts: Vec<(bool, OutputCodec, bool)> = Vec::new();
    let codecs: &[OutputCodec] =
        if plan.codec == OutputCodec::Hevc { &[OutputCodec::Hevc, OutputCodec::H264] } else { &[OutputCodec::H264] };
    for &c in codecs {
        if opts.hardware_encoder {
            attempts.push((true, c, true));
        }
        attempts.push((false, c, true));
    }
    attempts.push((false, OutputCodec::H264, false));
    free_destination(dst)?;
    let mut last = io::Error::other("sin intentos");
    for (hw, codec, audio) in attempts {
        // Each attempt writes a file of its own; only the one that finished is renamed to `dst`,
        // and it never replaces a file that appeared meanwhile.
        let tmp = attempt_path(dst);
        match run(src, &tmp, plan, hw, codec, audio, cancel, tick) {
            Ok(r) => match acervo_core::platform::FsOps::rename_no_replace(&crate::fs::WinFs, &tmp, dst) {
                Ok(()) => return Ok(r),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            },
            Err(f) => {
                let _ = std::fs::remove_file(&tmp);
                if !f.setup {
                    return Err(f.error);
                }
                last = f.error;
            }
        }
    }
    Err(last)
}

/// `Err(AlreadyExists)` if something (a file or a link, even a dangling one) is already at `dst`.
/// Nothing is removed: the destination is the caller's reservation or a file that is not ours.
fn free_destination(dst: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "el destino ya existe"));
    }
    Ok(())
}

/// A name for one attempt, in the destination's folder and unique within the process.
fn attempt_path(dst: &Path) -> std::path::PathBuf {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dst.with_file_name(format!("{name}.{}-{n}-{nanos}.intento", std::process::id()))
}

/// Enhances `src` according to `plan` and writes an MP4 to `dst` (which is overwritten; the caller
/// writes it as a partial and renames it). `progress` receives the fraction done (0..1, or
/// negative if the duration is unknown). It stops with `cancel` and fails if
/// `opts.stall_timeout` passes without advancing. It never modifies `src`.
pub fn enhance(
    src: &Path,
    dst: &Path,
    plan: &EnhancePlan,
    opts: EnhanceRunOptions,
    cancel: Arc<AtomicBool>,
    progress: Arc<dyn Fn(f64) + Send + Sync>,
) -> io::Result<EnhanceReport> {
    let (src, dst, plan) = (src.to_path_buf(), dst.to_path_buf(), plan.clone());
    let c = cancel.clone();
    watched("acervo-mejora-video", opts.stall_timeout, opts.low_priority, cancel, progress, move |tick| {
        enhance_now(&src, &dst, &plan, opts, &c, tick)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_destination_that_appeared_is_never_replaced_or_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("mejorada.mp4.acervo-parcial");
        std::fs::write(&dst, b"archivo ajeno").unwrap();
        let err = free_destination(&dst).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dst).unwrap(), b"archivo ajeno", "el archivo ajeno sigue intacto");
        let free = dir.path().join("libre.mp4.acervo-parcial");
        assert!(free_destination(&free).is_ok());
    }

    #[test]
    fn each_attempt_writes_its_own_file_next_to_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("mejorada.mp4.acervo-parcial");
        let (a, b) = (attempt_path(&dst), attempt_path(&dst));
        assert_ne!(a, b);
        assert_eq!(a.parent(), dst.parent(), "misma carpeta: el renombrado no cruza discos");
        assert!(!a.exists() && !b.exists());
    }

    #[test]
    fn interlace_modes_from_media_foundation() {
        assert_eq!(interlace_of(MFVideoInterlace_Progressive.0 as u32), Interlace::Progressive);
        assert_eq!(interlace_of(MFVideoInterlace_FieldInterleavedUpperFirst.0 as u32), Interlace::TopFirst);
        assert_eq!(interlace_of(MFVideoInterlace_FieldInterleavedLowerFirst.0 as u32), Interlace::BottomFirst);
        assert_eq!(interlace_of(MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32), Interlace::Mixed);
        assert_eq!(interlace_of(0), Interlace::Unknown);
    }

    #[test]
    fn field_order_follows_the_sample_then_the_type() {
        // SAFETY: s is a sample created by MFCreateSample in this test and owned by the block; it is used only here.
        unsafe {
            let s = MFCreateSample().unwrap();
            assert_eq!(fields_of(&s, Interlace::Progressive), FieldOrder::Progressive);
            assert_eq!(fields_of(&s, Interlace::BottomFirst), FieldOrder::BottomFirst);
            assert_eq!(fields_of(&s, Interlace::Mixed), FieldOrder::Progressive);
            s.SetUINT32(&MFSampleExtension_Interlaced, 1).unwrap();
            assert_eq!(fields_of(&s, Interlace::Mixed), FieldOrder::TopFirst);
            s.SetUINT32(&MFSampleExtension_BottomFieldFirst, 1).unwrap();
            assert_eq!(fields_of(&s, Interlace::Mixed), FieldOrder::BottomFirst);
            s.SetUINT32(&MFSampleExtension_Interlaced, 0).unwrap();
            assert_eq!(fields_of(&s, Interlace::TopFirst), FieldOrder::Progressive);
        }
    }

    #[test]
    fn super_resolution_is_measured_on_the_third_frame_and_then_periodically() {
        let at: Vec<u64> = (1..=1000).filter(|f| measure_now(*f)).collect();
        assert_eq!(at, vec![3, 300, 600, 900]);
    }

    #[test]
    fn extension_structs_have_the_driver_layout() {
        assert_eq!(std::mem::size_of::<NvidiaStreamExtension>(), 12);
        assert_eq!(std::mem::size_of::<IntelVpeExtension>(), 16);
        assert_eq!(format!("{NVIDIA_PPE_GUID:?}").to_lowercase(), "d43ce1b3-1f4b-48ac-baee-c3c25375e6f7");
    }
}
