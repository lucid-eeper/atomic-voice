//! Dynamic loader for NVIDIA Audio Effects SDK (`NVAudioEffects.dll`).
//!
//! Uses `LoadLibraryExW(LOAD_WITH_ALTERED_SEARCH_PATH)` so TensorRT / CUDA
//! companion DLLs inside the SDK folder resolve cleanly without touching PATH.

use crate::ns::{FRAME, SAMPLE_RATE};
use anyhow::{anyhow, bail, Context, Result};
use std::ffi::{c_char, c_float, c_int, c_uint, c_void, CString};
use std::path::{Path, PathBuf};

type NvAfxHandle = *mut c_void;
type NvAfxStatus = c_int;
const NVAFX_STATUS_SUCCESS: NvAfxStatus = 0;

type FnCreateEffect = unsafe extern "C" fn(*const c_char, *mut NvAfxHandle) -> NvAfxStatus;
type FnDestroyEffect = unsafe extern "C" fn(NvAfxHandle) -> NvAfxStatus;
type FnSetString = unsafe extern "C" fn(NvAfxHandle, *const c_char, *const c_char) -> NvAfxStatus;
type FnSetU32 = unsafe extern "C" fn(NvAfxHandle, *const c_char, c_uint) -> NvAfxStatus;
type FnSetFloat = unsafe extern "C" fn(NvAfxHandle, *const c_char, c_float) -> NvAfxStatus;
type FnLoad = unsafe extern "C" fn(NvAfxHandle) -> NvAfxStatus;
type FnRun = unsafe extern "C" fn(
    NvAfxHandle,
    *const *const c_float,
    *const *mut c_float,
    c_uint,
    c_uint,
) -> NvAfxStatus;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(lp_lib_file_name: *const u16, h_file: *mut c_void, dw_flags: u32) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

unsafe fn load_sym<T>(module: *mut c_void, name: &[u8]) -> Result<T> {
    let ptr = GetProcAddress(module, name.as_ptr() as *const c_char);
    if ptr.is_null() {
        let s = std::str::from_utf8(&name[..name.len().saturating_sub(1)]).unwrap_or("?");
        bail!("missing symbol {s} in NVAudioEffects.dll");
    }
    Ok(std::mem::transmute_copy(&ptr))
}

fn candidate_sdk_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.push(PathBuf::from(r"C:\Program Files\NVIDIA Corporation\NVIDIA Audio Effects SDK"));
    dirs.push(PathBuf::from(r"C:\Program Files\NVIDIA Corporation\NVIDIA Broadcast"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.join("nvafx"));
        }
    }
    dirs
}

fn find_dll_and_model(model_prefix: &str) -> Option<(PathBuf, PathBuf)> {
    for dir in candidate_sdk_dirs() {
        let dll = dir.join("NVAudioEffects.dll");
        if dll.is_file() {
            let exact = dir.join("models").join(format!("{model_prefix}.trtpkg"));
            if exact.is_file() {
                return Some((dll, exact));
            }
            let models_dir = dir.join("models");
            if let Ok(rd) = std::fs::read_dir(&models_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if let Some(n) = p.file_name().and_then(|x| x.to_str()) {
                        if n.starts_with(model_prefix) && n.ends_with(".trtpkg") {
                            return Some((dll, p));
                        }
                    }
                }
            }
        }
    }
    None
}

fn to_wide_null(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

pub struct NvDenoiser {
    module: *mut c_void,
    handle: NvAfxHandle,
    fn_destroy: FnDestroyEffect,
    fn_set_float: FnSetFloat,
    fn_run: FnRun,
    intensity: f32,
}

impl NvDenoiser {
    pub fn is_available() -> bool {
        find_dll_and_model("denoiser_48k").is_some()
    }

    pub fn try_load(intensity: f32) -> Result<Self> {
        Self::try_load_effect("denoiser", "denoiser_48k", intensity)
    }

    pub fn try_load_dereverb_denoiser(intensity: f32) -> Result<Self> {
        Self::try_load_effect("dereverb_denoiser", "dereverb_denoiser_48k", intensity)
    }

    pub fn try_load_dereverb(intensity: f32) -> Result<Self> {
        Self::try_load_effect("dereverb", "dereverb_48k", intensity)
    }

    pub fn try_load_effect(effect_selector: &str, model_prefix: &str, intensity: f32) -> Result<Self> {
        let (dll_path, model_path) = find_dll_and_model(model_prefix)
            .ok_or_else(|| anyhow!("NVIDIA Audio Effects SDK / {model_prefix}.trtpkg not found"))?;
        let wide = to_wide_null(&dll_path);
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
        if module.is_null() {
            bail!("failed to load {}", dll_path.display());
        }

        let load_res = (|| -> Result<Self> {
            unsafe {
                let fn_create: FnCreateEffect = load_sym(module, b"NvAFX_CreateEffect\0")?;
                let fn_destroy: FnDestroyEffect = load_sym(module, b"NvAFX_DestroyEffect\0")?;
                let fn_set_str: FnSetString = load_sym(module, b"NvAFX_SetString\0")?;
                let fn_set_u32: FnSetU32 = load_sym(module, b"NvAFX_SetU32\0")?;
                let fn_set_float: FnSetFloat = load_sym(module, b"NvAFX_SetFloat\0")?;
                let fn_load: FnLoad = load_sym(module, b"NvAFX_Load\0")?;
                let fn_run: FnRun = load_sym(module, b"NvAFX_Run\0")?;

                let sel_c = CString::new(effect_selector).context("invalid effect selector")?;
                let mut handle: NvAfxHandle = std::ptr::null_mut();
                let st = fn_create(sel_c.as_ptr(), &mut handle);
                if st != NVAFX_STATUS_SUCCESS || handle.is_null() {
                    bail!("NvAFX_CreateEffect({effect_selector}) returned {st}");
                }

                let init_res = (|| -> Result<()> {
                    let m_c = CString::new(model_path.to_string_lossy().as_bytes())
                        .context("invalid model path")?;
                    let st_m = fn_set_str(handle, b"model_path\0".as_ptr() as *const c_char, m_c.as_ptr());
                    if st_m != NVAFX_STATUS_SUCCESS {
                        bail!("NvAFX_SetString(model_path) returned {st_m}");
                    }
                    let _ = fn_set_u32(handle, b"sample_rate\0".as_ptr() as *const c_char, SAMPLE_RATE);
                    let _ = fn_set_u32(handle, b"input_sample_rate\0".as_ptr() as *const c_char, SAMPLE_RATE);
                    let _ = fn_set_u32(handle, b"num_channels\0".as_ptr() as *const c_char, 1);
                    let clamped = intensity.clamp(0.0, 1.0);
                    let _ = fn_set_float(handle, b"intensity_ratio\0".as_ptr() as *const c_char, clamped);

                    let st_l = fn_load(handle);
                    if st_l != NVAFX_STATUS_SUCCESS {
                        bail!("NvAFX_Load returned {st_l}");
                    }
                    Ok(())
                })();

                if let Err(e) = init_res {
                    let _ = fn_destroy(handle);
                    return Err(e);
                }

                Ok(NvDenoiser {
                    module,
                    handle,
                    fn_destroy,
                    fn_set_float,
                    fn_run,
                    intensity: intensity.clamp(0.0, 1.0),
                })
            }
        })();

        if load_res.is_err() {
            unsafe {
                FreeLibrary(module);
            }
        }
        load_res
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32], intensity: f32) -> bool {
        debug_assert_eq!(input.len(), FRAME);
        debug_assert_eq!(output.len(), FRAME);
        let clamped = intensity.clamp(0.0, 1.0);
        if (clamped - self.intensity).abs() > 1e-4 {
            self.intensity = clamped;
            unsafe {
                let _ = (self.fn_set_float)(
                    self.handle,
                    b"intensity_ratio\0".as_ptr() as *const c_char,
                    clamped,
                );
            }
        }
        let in_ptr = input.as_ptr();
        let out_ptr = output.as_mut_ptr();
        let in_arr = [in_ptr];
        let out_arr = [out_ptr];
        let st = unsafe {
            (self.fn_run)(
                self.handle,
                in_arr.as_ptr(),
                out_arr.as_ptr(),
                FRAME as c_uint,
                1,
            )
        };
        st == NVAFX_STATUS_SUCCESS
    }
}

impl Drop for NvDenoiser {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                let _ = (self.fn_destroy)(self.handle);
            }
            if !self.module.is_null() {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvafx_loads_and_processes_when_sdk_present() {
        if !NvDenoiser::is_available() {
            return;
        }
        let mut nv = NvDenoiser::try_load(0.9).expect("load NVIDIA Audio Effects SDK");
        let input = [0.02f32; FRAME];
        let mut output = [0.0f32; FRAME];
        assert!(nv.process(&input, &mut output, 0.9), "NvAFX_Run denoiser succeeded");
        assert!(output.iter().all(|x| x.is_finite()));

        let mut nv_dd = NvDenoiser::try_load_dereverb_denoiser(0.9).expect("load dereverb_denoiser");
        assert!(nv_dd.process(&input, &mut output, 0.9), "NvAFX_Run dereverb_denoiser succeeded");
        assert!(output.iter().all(|x| x.is_finite()));

        let mut nv_dr = NvDenoiser::try_load_dereverb(0.9).expect("load dereverb");
        assert!(nv_dr.process(&input, &mut output, 0.9), "NvAFX_Run dereverb succeeded");
        assert!(output.iter().all(|x| x.is_finite()));
    }
}
