//! `FaceEngine` with Windows ML built into Windows (ADR-0010): YuNet and SFace in ONNX,
//! on DirectML on the high-performance GPU and falling back to CPU.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use acervo_core::platform::FaceEngine;
use windows::core::{Interface, HSTRING};
use windows::Foundation::IMemoryBufferReference;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory6, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
};
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::AI::MachineLearning::{
    LearningModel, LearningModelBinding, LearningModelDevice, LearningModelDeviceKind,
    LearningModelSession, TensorFeatureDescriptor, TensorFloat,
};

use crate::util::{ensure_com, to_io};

/// File name of the detector (OpenCV Zoo, MIT).
pub const DETECTOR_FILE: &str = "face_detection_yunet_2023mar.onnx";
/// File name of the recognizer (OpenCV Zoo, Apache-2.0).
pub const EMBEDDER_FILE: &str = "face_recognition_sface_2021dec.onnx";
/// SHA-256 of the detector as published by OpenCV Zoo (the same pin as `scripts/fetch-models.py`).
pub const DETECTOR_SHA256: &str = "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4";
/// SHA-256 of the recognizer as published by OpenCV Zoo.
pub const EMBEDDER_SHA256: &str = "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79";

/// Checks the two model files in `dir` against their pinned SHA-256. A file that differs is refused
/// (`InvalidData`) before Windows ML reads it: a replaced model is not loaded.
pub fn verify_models(dir: &Path) -> io::Result<()> {
    for (file, expected) in [(DETECTOR_FILE, DETECTOR_SHA256), (EMBEDDER_FILE, EMBEDDER_SHA256)] {
        let got = acervo_core::hash::to_hex(&acervo_core::hash::sha256_file(&dir.join(file))?);
        if got != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("el modelo {file} no es el verificado (SHA-256 {got}); no se carga"),
            ));
        }
    }
    Ok(())
}

/// Order of YuNet outputs required by the `FaceEngine::detect` contract.
pub const YUNET_OUTPUTS: [&str; 12] = [
    "cls_8", "cls_16", "cls_32", "obj_8", "obj_16", "obj_32", "bbox_8", "bbox_16", "bbox_32",
    "kps_8", "kps_16", "kps_32",
];

struct Model {
    session: LearningModelSession,
    input: HSTRING,
    shape: Vec<i64>,
    outputs: Vec<HSTRING>,
}

impl Model {
    fn load(path: &Path, device: &LearningModelDevice, outputs: &[&str]) -> io::Result<Self> {
        let model =
            LearningModel::LoadFromFilePath(&HSTRING::from(path.as_os_str())).map_err(to_io)?;
        let input = model
            .InputFeatures()
            .map_err(to_io)?
            .GetAt(0)
            .map_err(to_io)?;
        let name = input.Name().map_err(to_io)?;
        let desc: TensorFeatureDescriptor = input.cast().map_err(to_io)?;
        let shape: Vec<i64> = desc.Shape().map_err(to_io)?.into_iter().collect();
        if shape.iter().any(|&d| d <= 0) {
            return Err(io::Error::other(
                "el modelo tiene dimensiones de entrada dinámicas",
            ));
        }
        let session =
            LearningModelSession::CreateFromModelOnDevice(&model, device).map_err(to_io)?;
        Ok(Self {
            session,
            input: name,
            shape,
            outputs: outputs.iter().map(|s| HSTRING::from(*s)).collect(),
        })
    }

    fn input_len(&self) -> usize {
        self.shape.iter().product::<i64>() as usize
    }

    fn run(&self, data: &[f32]) -> io::Result<Vec<Vec<f32>>> {
        if data.len() != self.input_len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tamaño de tensor de entrada incorrecto",
            ));
        }
        let tensor =
            TensorFloat::CreateFromShapeArrayAndDataArray(&self.shape, data).map_err(to_io)?;
        let binding = LearningModelBinding::CreateFromSession(&self.session).map_err(to_io)?;
        binding.Bind(&self.input, &tensor).map_err(to_io)?;
        let result = self
            .session
            .Evaluate(&binding, &HSTRING::new())
            .map_err(to_io)?;
        if !result.Succeeded().map_err(to_io)? {
            return Err(io::Error::other(format!(
                "Windows ML falló (0x{:08X})",
                result.ErrorStatus().unwrap_or(0)
            )));
        }
        let outs = result.Outputs().map_err(to_io)?;
        let mut all = Vec::with_capacity(self.outputs.len());
        for name in &self.outputs {
            let t: TensorFloat = outs.Lookup(name).map_err(to_io)?.cast().map_err(to_io)?;
            all.push(read_tensor(&t)?);
        }
        Ok(all)
    }
}

/// Copies the content of an output tensor accessing its memory at once (iterating the
/// `IVectorView` would make one COM call per element).
fn read_tensor(t: &TensorFloat) -> io::Result<Vec<f32>> {
    let reference: IMemoryBufferReference = t.CreateReference().map_err(to_io)?;
    let access: IMemoryBufferByteAccess = reference.cast().map_err(to_io)?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut cap = 0u32;
    unsafe { access.GetBuffer(&mut ptr, &mut cap) }.map_err(to_io)?;
    if ptr.is_null() || !cap.is_multiple_of(4) {
        return Err(io::Error::other("tensor de salida sin memoria accesible"));
    }
    let n = cap as usize / 4;
    let mut out = vec![0f32; n];
    // Copies byte by byte to an own buffer: pointer alignment from WinML is not assumed.
    unsafe { std::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr() as *mut u8, n * 4) };
    drop(access);
    let _ = reference.Close();
    Ok(out)
}

struct Engines {
    detector: Model,
    embedder: Model,
}

/// Face engine over Windows ML. The sessions are used under a `Mutex`: Windows ML already
/// parallelizes inside each evaluation.
pub struct WinFaceEngine {
    engines: Mutex<Engines>,
    device: String,
}

fn gpu_name() -> Option<String> {
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter1 = factory
            .EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
            .ok()?;
        let desc = adapter.GetDesc1().ok()?;
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        Some(String::from_utf16_lossy(&desc.Description[..end]))
    }
}

fn load_on(kind: LearningModelDeviceKind, det: &Path, emb: &Path) -> io::Result<Engines> {
    let device = LearningModelDevice::Create(kind).map_err(to_io)?;
    let engines = Engines {
        detector: Model::load(det, &device, &YUNET_OUTPUTS)?,
        embedder: Model::load(emb, &device, &["fc1"])?,
    };
    // First test evaluation: some drivers only fail here.
    engines
        .detector
        .run(&vec![0.0; engines.detector.input_len()])?;
    engines
        .embedder
        .run(&vec![0.0; engines.embedder.input_len()])?;
    Ok(engines)
}

impl WinFaceEngine {
    /// Loads the models from `models_dir`. With `prefer_gpu` it tries DirectML on the
    /// high-performance GPU and, if creation or the test evaluation fails, uses the CPU.
    pub fn new(models_dir: &Path, prefer_gpu: bool) -> io::Result<Self> {
        ensure_com();
        let det: PathBuf = models_dir.join(DETECTOR_FILE);
        let emb: PathBuf = models_dir.join(EMBEDDER_FILE);
        for p in [&det, &emb] {
            if !p.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "falta el modelo {} (ejecuta `python scripts/fetch-models.py`)",
                        p.display()
                    ),
                ));
            }
        }
        verify_models(models_dir)?;
        if prefer_gpu {
            if let Ok(engines) =
                load_on(LearningModelDeviceKind::DirectXHighPerformance, &det, &emb)
            {
                let device = format!("GPU: {}", gpu_name().unwrap_or_else(|| "DirectML".into()));
                return Ok(Self {
                    engines: Mutex::new(engines),
                    device,
                });
            }
        }
        let engines = load_on(LearningModelDeviceKind::Cpu, &det, &emb)?;
        Ok(Self {
            engines: Mutex::new(engines),
            device: "CPU".into(),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&Engines) -> io::Result<T>) -> io::Result<T> {
        ensure_com();
        let guard = self
            .engines
            .lock()
            .map_err(|_| io::Error::other("motor de caras envenenado"))?;
        f(&guard)
    }
}

impl FaceEngine for WinFaceEngine {
    fn detect(&self, input: &[f32]) -> io::Result<Vec<Vec<f32>>> {
        self.with(|e| e.detector.run(input))
    }

    fn embed(&self, input: &[f32]) -> io::Result<Vec<f32>> {
        self.with(|e| e.embedder.run(input))
            .map(|mut v| v.remove(0))
    }

    fn device(&self) -> String {
        self.device.clone()
    }
}
