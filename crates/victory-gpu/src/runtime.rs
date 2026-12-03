//! Select the D3D12 runtime before creating a device or calling the root-signature exports.

use std::ffi::c_void;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Globalization::{CP_UTF8, GetACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::core::{BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCSTR, PCWSTR, Result, s, w};

const AGILITY_SDK_VERSION: u32 = 620;

pub(crate) fn factory() -> Option<&'static ID3D12DeviceFactory> {
    static FACTORY: OnceLock<Option<ID3D12DeviceFactory>> = OnceLock::new();
    FACTORY.get_or_init(select_factory).as_ref()
}

fn select_factory() -> Option<ID3D12DeviceFactory> {
    match try_load_factory() {
        Ok(Some(factory)) => {
            tracing::info!(
                sdk_version = AGILITY_SDK_VERSION,
                "using app-local D3D12 Agility SDK"
            );
            return Some(factory);
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not initialize app-local D3D12 Agility SDK"),
    }
    let version = system_version().unwrap_or_else(|| "unknown".into());
    tracing::info!(%version, "using Windows system D3D12");
    None
}

fn try_load_factory() -> anyhow::Result<Option<ID3D12DeviceFactory>> {
    let dir = std::env::current_exe()?.with_file_name("D3D12");
    if dir.join("D3D12Core.dll").is_file() {
        return Ok(Some(load_factory(&dir)?));
    }
    Ok(None)
}

fn load_factory(dir: &Path) -> Result<ID3D12DeviceFactory> {
    type GetInterface =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

    let path = sdk_path(dir)?;
    // SAFETY: d3d12.dll is already linked. Resolve the optional export dynamically so
    // Windows versions without it can start and use their own runtime.
    unsafe {
        let module = GetModuleHandleW(w!("d3d12.dll"))?;
        let get_interface =
            GetProcAddress(module, s!("D3D12GetInterface")).ok_or_else(Error::from_thread)?;
        let get_interface: GetInterface = std::mem::transmute(get_interface);
        let mut configuration = std::ptr::null_mut();
        get_interface(
            &CLSID_D3D12SDKConfiguration,
            &ID3D12SDKConfiguration1::IID,
            &mut configuration,
        )
        .ok()?;
        if configuration.is_null() {
            return Err(Error::empty());
        }
        let configuration = ID3D12SDKConfiguration1::from_raw(configuration);
        let factory: ID3D12DeviceFactory =
            configuration.CreateDeviceFactory(AGILITY_SDK_VERSION, PCSTR(path.as_ptr()))?;
        factory.SetFlags(D3D12_DEVICE_FACTORY_FLAG_ALLOW_RETURNING_EXISTING_DEVICE)?;
        // The title and our pipeline helpers also use d3d12.dll's free functions.
        factory.ApplyToGlobalState()?;
        Ok(factory)
    }
}

fn sdk_path(dir: &Path) -> Result<Vec<u8>> {
    let wide: Vec<_> = dir
        .as_os_str()
        .encode_wide()
        .chain([b'\\' as u16, 0])
        .collect();
    // SAFETY: both conversions use the same NUL-terminated input buffer.
    unsafe {
        let code_page = GetACP();
        let (flags, mut substituted) = if code_page == CP_UTF8 {
            (0, None)
        } else {
            (WC_NO_BEST_FIT_CHARS, Some(BOOL(0)))
        };
        let size = WideCharToMultiByte(code_page, flags, &wide, None, PCSTR::null(), None);
        if size == 0 {
            return Err(Error::from_thread());
        }
        let mut path = vec![0; size as usize];
        if WideCharToMultiByte(
            code_page,
            flags,
            &wide,
            Some(&mut path),
            PCSTR::null(),
            substituted.as_mut().map(std::ptr::from_mut),
        ) == 0
        {
            return Err(Error::from_thread());
        }
        if substituted.is_some_and(BOOL::as_bool) {
            return Err(Error::new(
                E_INVALIDARG,
                "Agility SDK path cannot be represented in the Windows ANSI code page",
            ));
        }
        Ok(path)
    }
}

pub(crate) fn create_device(adapter: Option<&IUnknown>) -> Result<ID3D12Device> {
    let mut device = None;
    // SAFETY: the adapter (when supplied) lives across the call and the output is writable.
    unsafe {
        match factory() {
            Some(factory) => factory.CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?,
            None => D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?,
        }
    }
    device.ok_or_else(Error::empty)
}

pub(crate) fn configuration_interface<T: Interface>(class: &GUID) -> Result<T> {
    // SAFETY: callers supply the D3D12 configuration class for the requested COM interface.
    unsafe {
        if let Some(factory) = factory() {
            return factory.GetConfigurationInterface(class);
        }
        let mut interface = None;
        D3D12GetDebugInterface(&mut interface)?;
        interface.ok_or_else(Error::empty)
    }
}

fn system_version() -> Option<String> {
    let mut dir = [0; 260];
    // SAFETY: the API receives the size of the writable buffer.
    let len = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    if len == 0 || len >= dir.len() {
        return None;
    }
    let dir = PathBuf::from(std::ffi::OsString::from_wide(&dir[..len]));
    file_version(&dir.join("D3D12Core.dll")).or_else(|| file_version(&dir.join("d3d12.dll")))
}

fn file_version(path: &Path) -> Option<String> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the filename is NUL-terminated and the version buffer stays live through the query.
    unsafe {
        let path = PCWSTR(path.as_ptr());
        let size = GetFileVersionInfoSizeW(path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(path, None, size, data.as_mut_ptr().cast()).ok()?;
        let mut info = std::ptr::null_mut();
        let mut len = 0;
        if !VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut len).as_bool()
            || info.is_null()
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let info = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        Some(format!(
            "{}.{}.{}.{}",
            info.dwFileVersionMS >> 16,
            info.dwFileVersionMS & 0xffff,
            info.dwFileVersionLS >> 16,
            info.dwFileVersionLS & 0xffff,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;

    #[test]
    #[ignore = "requires a Windows D3D12 GPU; run in a fresh process with or without the SDK"]
    fn device_and_root_signature() {
        let core = std::env::current_exe()
            .unwrap()
            .with_file_name("D3D12")
            .join("D3D12Core.dll");
        // Serialize first: the title can do this before creating a device.
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
                    ..Default::default()
                },
            },
        };
        let mut blob: Option<ID3DBlob> = None;
        let hr = crate::root::serialize_versioned(
            (&raw const desc).cast(),
            (&raw mut blob).cast(),
            std::ptr::null_mut(),
        );
        HRESULT(hr).ok().unwrap();
        assert_eq!(factory().is_some(), core.is_file());
        let blob = blob.unwrap();
        let device = create_device(None).unwrap();
        // SAFETY: the serialization blob owns the bytes for the duration of the call.
        unsafe {
            let bytes =
                std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
            let _: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
            let device_sdk = device
                .cast::<ID3D12DeviceConfiguration>()
                .ok()
                .map(|configuration| configuration.GetDesc().SDKVersion);
            if factory().is_some() {
                assert_eq!(device_sdk, Some(AGILITY_SDK_VERSION));
            }
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
            let options19 = device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS19,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            );
            println!(
                "Agility factory: {}; device SDK: {:?}; system file version: {}; OPTIONS19: {:?}; max views: {}; anisotropic point mip: {}",
                factory().is_some(),
                device_sdk,
                system_version().unwrap_or_default(),
                options19,
                options.MaxViewDescriptorHeapSize,
                options.AnisoFilterWithPointMipSupported.as_bool(),
            );
        }
    }
}
