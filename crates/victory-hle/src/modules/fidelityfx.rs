//! `amd_fidelityfx_loader_xbox.dll`, redirected to a PC FidelityFX DLL.
//!
//! The Series S title upscales with AMD's FSR 4 through the FidelityFX API
//! (`ffxCreateContext`, `ffxDispatch`, ...). The console build and the PC
//! build export the same five functions. With `VICTORY_FSR_DLL=<path>` set
//! (`amd_fidelityfx_upscaler_dx12.dll`, or the `loader_dx12` beside it) the
//! title's loader is not mapped: its `LoadLibrary` gets this module, and
//! each call goes to the PC DLL, so tools that hook that DLL (OptiScaler)
//! see the title's upscaler like any PC game's.
//!
//! The PC DLL needs real D3D12 objects where the title passes its console
//! ones: the device in the context's backend description, and in a
//! dispatch the command list and the textures, which get the host list the
//! title's list records onto and the host textures behind the title's, in
//! the states the title declares. Descriptions are patched in place for the
//! call and restored after it.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use victory_gpu::external;
pub use victory_gpu::external::dump_provider_trace;
mod context;
use context::{Context, Turn};

fn warn_skipped(reason: &'static str) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_none_or(|at| at.elapsed().as_secs() >= 1) {
        tracing::warn!(reason, "FidelityFX skipped a call");
        *last = Some(std::time::Instant::now());
    }
}

fn key(context: *mut *mut c_void) -> usize {
    // SAFETY: a non-null argument names the title's context variable.
    if context.is_null() {
        0
    } else {
        unsafe { context.read() as usize }
    }
}

struct ProviderCall {
    tracked: Option<Arc<Context>>,
    turn: Option<Turn>,
}

impl ProviderCall {
    fn new(context: *mut *mut c_void, global_allowed: bool) -> Option<Self> {
        let (token, tracked) = Context::lookup(context);
        if token == 0 && global_allowed {
            return Some(Self {
                tracked,
                turn: None,
            });
        }
        let turn = if context::safe() {
            let Some(ctx) = &tracked else {
                warn_skipped("the context is no longer live");
                return None;
            };
            Some(ctx.admit())
        } else {
            None
        };
        Some(Self { tracked, turn })
    }

    fn enter(
        &self,
        list: usize,
        raw: *mut *mut c_void,
        call: impl FnOnce(*mut *mut c_void) -> u32,
    ) -> u32 {
        if let Some(turn) = &self.turn {
            return turn.enter(list, call);
        }
        call(raw)
    }

    fn trace(&self, list: usize, call: impl FnOnce() -> u32) -> u32 {
        if let Some(ctx) = &self.tracked {
            ctx.event("provider entry", list);
        }
        let code = call();
        if let Some(ctx) = &self.tracked {
            ctx.event("provider exit", list);
        }
        code
    }

    fn keep(&self, pass: &external::Pass, list: usize) {
        if let Some(ctx) = &self.tracked {
            pass.keep_provider(
                list,
                ctx.id(),
                ctx.fence.clone(),
                self.turn
                    .as_ref()
                    .map(|t| t.0.clone() as Arc<dyn Send + Sync>),
            );
        }
    }
}

use crate::HleModule;

/// The environment variable that turns the redirect on.
const VARIABLE: &str = "VICTORY_FSR_DLL";

/// The title DLLs the redirect answers for.
const DLLS: [&str; 3] = [
    "amd_fidelityfx_loader_xbox.dll",
    "amd_fidelityfx_upscaler_xbox.dll",
    "amd_fidelityfx_framegeneration_xbox.dll",
];

fn path() -> Option<std::path::PathBuf> {
    victory_core::env::var_os(VARIABLE)
        .filter(|p| !p.is_empty())
        .map(Into::into)
}

/// Whether the redirect is on.
pub fn enabled() -> bool {
    path().is_some()
}

/// Before the title starts: the PC FSR DLL is loaded and an upscaler context made on
/// this PC's card. If either fails, FSR is turned off for the run (`VICTORY_FSR_DLL`, `KLBF_X_FSR` and
/// frame generation's `KLBF_FRAMEGEN`) and the title uses its own upscaler (the caption then says
/// "Title upscaler"), instead of a title that cannot upscale. Call it before anything reads them.
pub fn check_at_start() {
    let Some(path) = path() else { return };
    let why = match load(&path) {
        Err(e) => Some(e),
        Ok(api) => match victory_gpu::external::with_probe_device(|device| try_context(&api, device)) {
            None => Some("no D3D12 card".into()),
            Some(Err(code)) => Some(format!("ffxCreateContext returned {code}")),
            Some(Ok(())) => None,
        },
    };
    if let Some(why) = why {
        tracing::warn!(%why, "AMD FSR cannot start on this PC: the built-in upscaler is used instead");
        println!("fidelityfx     AMD FSR cannot start on this PC ({why}): the built-in upscaler is used");
        // SAFETY: at the run's start, before other threads read the environment.
        unsafe {
            for v in [VARIABLE, "KLBF_X_FSR", "KLBF_FRAMEGEN"] {
                if v == victory_core::settings::FSR && victory_core::settings::enabled() {
                    // Keep the menu's requested mode. Without the DLL the resolution code
                    // falls back to the built-in scaler, even on the smaller profile.
                    continue;
                }
                std::env::remove_var(v);
                if let Some(alias) = victory_core::env::alias_name(v) {
                    std::env::remove_var(alias);
                }
            }
        }
    }
}

/// An upscaler context of a 1920x1080 to 3840x2160 upscale on `device`, made and destroyed.
fn try_context(api: &Api, device: *mut c_void) -> Result<(), u32> {
    // ffxCreateContextDescUpscale: header (type, next), flags, maxRenderSize, maxUpscaleSize, fpMessage.
    #[repr(C)]
    struct Upscale {
        ty: u64,
        next: *mut c_void,
        flags: u32,
        max_render: [u32; 2],
        max_upscale: [u32; 2],
        message: *const c_void,
    }
    let mut backend = [CREATE_BACKEND_DX12, 0, device as u64];
    let mut desc = Upscale { ty: CREATE_UPSCALE, next: backend.as_mut_ptr().cast(), flags: 0, max_render: [1920, 1080], max_upscale: [3840, 2160], message: std::ptr::null() };
    let mut context: *mut c_void = std::ptr::null_mut();
    // SAFETY: the PC DLL's exports, with descriptions of ours that outlive the calls.
    let code = unsafe { (api.create)(&mut context, (&raw mut desc).cast(), std::ptr::null()) };
    if code != OK {
        return Err(code);
    }
    // SAFETY: the context just made.
    unsafe { (api.destroy)(&mut context, std::ptr::null()) };
    Ok(())
}

/// Whether the title's `file` is answered by the redirect instead of being
/// mapped from the title's folder.
pub fn replaces(file: &str) -> bool {
    enabled() && DLLS.iter().any(|d| d.eq_ignore_ascii_case(file))
}

// ffxReturnCode_t
const OK: u32 = 0;
const ERROR: u32 = 1;
const ERROR_PARAMETER: u32 = 6;

// Description types (`ffx_api_types.h`, `ffx_api_dx12.h`, `ffx_upscale.h`).
const DESC_OVERRIDE_VERSION: u64 = 0x1;
const CREATE_BACKEND_DX12: u64 = 0x2;
const CREATE_UPSCALE: u64 = 0x1_0000;
const DISPATCH_UPSCALE: u64 = 0x1_0001;
const QUERY_JITTER_PHASE_COUNT: u64 = 0x1_0004;
/// (27/11) 0x1_0006 in `ffx_upscale.h` (SDK 2.4); 0x1_0002, read before, is a query's type, so
/// a reactive mask dispatch went to the PC DLL with the title's objects in it.
const DISPATCH_GENERATE_REACTIVE_MASK: u64 = 0x1_0006;

type Create = unsafe extern "system" fn(*mut *mut c_void, *mut u8, *const c_void) -> u32;
type Destroy = unsafe extern "system" fn(*mut *mut c_void, *const c_void) -> u32;
type Header = unsafe extern "system" fn(*mut *mut c_void, *mut u8) -> u32;

struct Api {
    create: Create,
    destroy: Destroy,
    configure: Header,
    query: Header,
    dispatch: Header,
}

/// The PC DLL's functions, loaded on first use.
fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let path = path()?;
        match load(&path) {
            Ok(api) => {
                println!("fidelityfx     {} (host, for the title's upscaler)", path.display());
                Some(api)
            }
            Err(error) => {
                tracing::error!(path = %path.display(), %error, "the PC FidelityFX DLL");
                None
            }
        }
    })
    .as_ref()
}

fn load(path: &std::path::Path) -> Result<Api, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path. The DLL's own folder is searched for
    // what it needs.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() {
        return Err(format!("LoadLibrary failed: {}", std::io::Error::last_os_error()));
    }
    let export = |name: &'static [u8]| {
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr()) }
            .map(|f| f as usize)
            .ok_or_else(|| format!("no export {}", String::from_utf8_lossy(&name[..name.len() - 1])))
    };
    // SAFETY: the five exports have these signatures in every FidelityFX
    // API DLL (`ffx_api.h`).
    unsafe {
        Ok(Api {
            create: std::mem::transmute::<usize, Create>(export(b"ffxCreateContext\0")?),
            destroy: std::mem::transmute::<usize, Destroy>(export(b"ffxDestroyContext\0")?),
            configure: std::mem::transmute::<usize, Header>(export(b"ffxConfigure\0")?),
            query: std::mem::transmute::<usize, Header>(export(b"ffxQuery\0")?),
            dispatch: std::mem::transmute::<usize, Header>(export(b"ffxDispatch\0")?),
        })
    }
}

/// Words of title memory changed for one call, put back after it.
#[derive(Default)]
struct Patches(Vec<(*mut usize, usize)>);

impl Patches {
    /// Sets the word at `at` to `new`.
    ///
    /// # Safety
    /// `at` is a writable, aligned word of a description the title passed.
    unsafe fn set(&mut self, at: *mut usize, new: usize) {
        // SAFETY: as the caller says.
        unsafe {
            self.0.push((at, at.read()));
            at.write(new);
        }
    }
}

#[derive(Default)]
struct StatePatches(Vec<(*mut u32, u32)>);

impl StatePatches {
    unsafe fn set(&mut self, at: *mut u32, state: u32) {
        // SAFETY: the resource state is writable until dispatch returns.
        unsafe {
            self.0.push((at, at.replace(state)));
        }
    }
}

impl Drop for StatePatches {
    fn drop(&mut self) {
        for &(at, old) in &self.0 {
            // SAFETY: the description outlives this guard.
            unsafe { at.write(old) };
        }
    }
}

impl Drop for Patches {
    fn drop(&mut self) {
        for &(at, old) in self.0.iter().rev() {
            // SAFETY: written by `set` on the same call.
            unsafe { at.write(old) };
        }
    }
}

/// Logs the description types a call carries, once per type: what the
/// title sends is not documented for the console build.
fn note(call: &str, head: *const u8) {
    static SEEN: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
    let mut node = head;
    for _ in 0..16 {
        if node.is_null() {
            break;
        }
        // SAFETY: a title description: type, then the next one.
        let (ty, next) = unsafe { (node.cast::<u64>().read_unaligned(), node.add(8).cast::<*const u8>().read_unaligned()) };
        let fresh = {
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            let key = (call.to_owned(), ty);
            let fresh = !seen.contains(&key);
            if fresh {
                seen.push(key);
            }
            fresh
        };
        if fresh {
            // SAFETY: the first 12 words of a description, as a dump to
            // learn its layout from.
            let words: Vec<u64> = (0..12).map(|i| unsafe { node.cast::<u64>().add(i).read_unaligned() }).collect();
            tracing::info!(call, ty = format_args!("{ty:#x}"), words = ?words.iter().map(|w| format!("{w:#x}")).collect::<Vec<_>>(), "FidelityFX description");
        }
        node = next;
    }
}

/// Replaces the title's device in the words `from..to` (byte offsets) of
/// description `node`.
fn swap_device(patches: &mut Patches, node: *mut u8, from: usize, to: usize, host: *mut c_void) {
    let mut at = from;
    while at + 8 <= to {
        // SAFETY: inside a description the title passed; read unaligned
        // first, patched only where it holds the title's device.
        unsafe {
            let word = node.add(at).cast::<usize>();
            if external::is_title_device(word.read_unaligned() as *const c_void) && word.is_aligned() {
                patches.set(word, host as usize);
            }
        }
        at += 8;
    }
}

/// `ffxCreateContext(context, desc, allocation callbacks)`: the backend
/// description names the host device; one is added if the title sends
/// none. The title's allocation callbacks are not passed on (the host DLL
/// allocates itself), nor is a version override: the title names a
/// provider of the console build.
extern "system" fn ffxCreateContext(context: *mut *mut c_void, desc: *mut u8, _alloc: *const c_void) -> u32 {
    let Some(api) = api() else { return ERROR };
    let Some(device) = external::host_device() else { return ERROR };
    note("create", desc);
    let mut patches = Patches::default();
    let mut backend = [CREATE_BACKEND_DX12, 0, device as u64];
    let mut has_backend = false;
    let mut last = desc;
    let mut previous: *mut u8 = std::ptr::null_mut();
    let mut node = desc;
    for _ in 0..32 {
        if node.is_null() {
            break;
        }
        // SAFETY: a title description: type, then the next one.
        let (ty, next) = unsafe { (node.cast::<u64>().read_unaligned(), node.add(8).cast::<*mut u8>().read_unaligned()) };
        if ty == CREATE_BACKEND_DX12 {
            has_backend = true;
            swap_device(&mut patches, node, 16, 24, device);
        }
        if ty == CREATE_UPSCALE && victory_gpu::framegen::on() {
            // Frame generation is made from the upscaler's flags (depth and motion
            // vector bits) and its largest render size.
            // SAFETY: `ffxCreateContextDescUpscale`: flags at +16, maxRenderSize at +20.
            let (flags, max_render) = unsafe {
                (node.add(16).cast::<u32>().read_unaligned(), [node.add(20).cast::<u32>().read_unaligned(), node.add(24).cast::<u32>().read_unaligned()])
            };
            victory_gpu::framegen::upscale_context(flags, max_render);
        }
        if ty == DESC_OVERRIDE_VERSION && !previous.is_null() {
            tracing::info!("FidelityFX: the title's version override is not passed to the host DLL");
            // SAFETY: the previous description's next-pointer word.
            unsafe { patches.set(previous.add(8).cast(), next as usize) };
        } else {
            previous = node;
        }
        last = node;
        node = next;
    }
    if !has_backend {
        tracing::info!("FidelityFX: no backend description from the title; adding the host device");
        // SAFETY: the last description's next-pointer word; `backend` lives
        // through the call.
        unsafe { patches.set(last.add(8).cast(), backend.as_mut_ptr() as usize) };
    }
    // SAFETY: the PC DLL's export, with a description the title wrote and
    // we patched.
    let code = unsafe { (api.create)(context, desc, std::ptr::null()) };
    drop(patches);
    tracing::info!(code, "ffxCreateContext on the host DLL");
    if code == 0
        && let Some(name) = provider_version(api.query, context)
    {
        victory_gpu::klbf_bench::note_provider(&name);
    }
    if code == OK && !context.is_null() {
        Context::register(context, api.destroy);
    }
    code
}

/// `ffxQueryGetProviderVersion` (`FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION`, 6; 5 is the version override): the version name of
/// the provider the DLL picked for `context` (27/11: outside RDNA 4 it falls back to FSR 3.1).
fn provider_version(query: Header, context: *mut *mut c_void) -> Option<String> {
    #[repr(C)]
    struct ProviderVersion {
        ty: u64,
        next: *mut c_void,
        id: u64,
        name: *const std::ffi::c_char,
    }
    let mut q = ProviderVersion { ty: QUERY_PROVIDER_VERSION, next: std::ptr::null_mut(), id: 0, name: std::ptr::null() };
    // SAFETY: the PC DLL's export, with a description of ours that outlives the call.
    let code = unsafe { query(context, (&raw mut q).cast()) };
    if code != 0 || q.name.is_null() {
        tracing::info!(code, "FidelityFX: no provider version");
        return None;
    }
    // SAFETY: a NUL-terminated name the DLL keeps.
    Some(unsafe { std::ffi::CStr::from_ptr(q.name) }.to_string_lossy().into_owned())
}

const QUERY_PROVIDER_VERSION: u64 = 6;

extern "system" fn ffxDestroyContext(context: *mut *mut c_void, _alloc: *const c_void) -> u32 {
    let Some(api) = api() else { return ERROR };
    if let Some(ctx) = Context::remove(context) {
        ctx.retire();
        if context::safe() {
            return OK;
        }
        ctx.event("native destroy", 0);
    } else if context::safe() {
        warn_skipped("the context is no longer live");
        return ERROR_PARAMETER;
    }
    // SAFETY: the PC DLL's export.
    unsafe { (api.destroy)(context, std::ptr::null()) }
}

/// A description with the title's device somewhere in its first words
/// (queries and configurations): the host's in its place.
fn with_host_device(call: &str, context: *mut *mut c_void, desc: *mut u8, f: impl FnOnce(&Api) -> Header) -> u32 {
    let Some(api) = api() else { return ERROR };
    note(call, desc);
    let mut patches = Patches::default();
    if let Some(device) = external::host_device() {
        let mut node = desc;
        for _ in 0..16 {
            if node.is_null() {
                break;
            }
            swap_device(&mut patches, node, 16, 96, device);
            // SAFETY: a title description's next-pointer word.
            node = unsafe { node.add(8).cast::<*mut u8>().read_unaligned() };
        }
    }
    // SAFETY: the PC DLL's export.
    unsafe { f(api)(context, desc) }
}

extern "system" fn ffxConfigure(context: *mut *mut c_void, desc: *mut u8) -> u32 {
    let Some(call) = ProviderCall::new(context, true) else {
        return ERROR_PARAMETER;
    };
    call.enter(0, context, |native| {
        let code = call.trace(0, || {
            with_host_device("configure", native, desc, |api| api.configure)
        });
        if code == OK
            && let Some(turn) = &call.turn
        {
            turn.0.configured();
        }
        code
    })
}

/// (27/11) `ffxQueryDescUpscaleGetJitterPhaseCount` is answered here, from its render and display
/// widths (words at +16 and +20, the answer's pointer at +24), with AMD's formula: the title divides
/// by it (+0x28f03e8), and the PC DLL's answer came back 0 at a render scale of 0.5.
/// Series X runs also hit `0xc0000094`.
extern "system" fn ffxQuery(context: *mut *mut c_void, desc: *mut u8) -> u32 {
    // SAFETY: a description: its type first.
    if !desc.is_null() && unsafe { desc.cast::<u64>().read_unaligned() } == QUERY_JITTER_PHASE_COUNT {
        // SAFETY: the description's words, as `ffx_upscale.h` lays them out.
        unsafe {
            let render = desc.add(16).cast::<u32>().read_unaligned();
            let output = desc.add(20).cast::<u32>().read_unaligned();
            let out = desc.add(24).cast::<*mut i32>().read_unaligned();
            if out.is_null() {
                return ERROR_PARAMETER;
            }
            let count = jitter_phase_count(render, output);
            out.write_unaligned(count);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::info!(render, output, count, "FidelityFX: jitter phase count answered here"));
        }
        return OK;
    }
    let Some(call) = ProviderCall::new(context, true) else {
        return ERROR_PARAMETER;
    };
    call.enter(0, context, |native| {
        call.trace(0, || {
            with_host_device("query", native, desc, |api| api.query)
        })
    })
}

/// AMD's jitter phase count (`ffxFsr3GetJitterPhaseCount`): 8 x (display / render)^2, never 0.
fn jitter_phase_count(render: u32, display: u32) -> i32 {
    if render == 0 {
        return 8;
    }
    let ratio = display as f32 / render as f32;
    ((8.0 * ratio * ratio) as i32).max(1)
}

/// `FfxApiResourceState` to the D3D12 resource state it means.
///
/// In the FidelityFX API's own layout (`ffx_api_types.h`, 1.1.0 to 2.4.0): COMMON 1 << 0,
/// UNORDERED_ACCESS 1 << 1, COMPUTE_READ 1 << 2, PIXEL_READ 1 << 3, COPY_SRC 1 << 4,
/// COPY_DEST 1 << 5, INDIRECT_ARGUMENT 1 << 6, PRESENT 1 << 7, RENDER_TARGET 1 << 8. This read
/// them one bit off, in the older SDK's layout: the title's colour (0xc, read by pixel and
/// compute shaders) went to PIXEL_SHADER_RESOURCE | COPY_SOURCE, a declared UNORDERED_ACCESS
/// to NON_PIXEL_SHADER_RESOURCE, and AMD's DLL recorded its barriers from states the textures
/// were not in (Series S path). `KLBF_VE_FFX_STATES_OLD=1`: the older layout, as before.
fn d3d12_state(ffx: u32) -> u32 {
    static OLD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let old = *OLD.get_or_init(|| victory_core::env::var_os("KLBF_VE_FFX_STATES_OLD").is_some_and(|v| v == "1"));
    d3d12_state_in(ffx, old)
}

/// [`d3d12_state`] in the API's layout, or (`old`) in the older SDK's.
fn d3d12_state_in(ffx: u32, old: bool) -> u32 {
    // (bit, D3D12 state); COMMON and PRESENT are D3D12's 0.
    const API: [(u32, u32); 7] =
        [(1 << 1, 0x8), (1 << 2, 0x40), (1 << 3, 0x80), (1 << 4, 0x800), (1 << 5, 0x400), (1 << 6, 0x200), (1 << 8, 0x4)];
    const OLDER: [(u32, u32); 7] =
        [(1 << 0, 0x8), (1 << 1, 0x40), (1 << 2, 0x80), (1 << 3, 0x800), (1 << 4, 0x400), (1 << 5, 0x200), (1 << 7, 0x4)];
    let table = if old { &OLDER } else { &API };
    table.iter().filter(|(bit, _)| ffx & bit != 0).fold(0, |state, (_, d3d)| state | d3d)
}

/// Where a dispatch description keeps its command list, and its resources
/// (each `FfxApiResource`: pointer, 32-byte description, state; 48 bytes)
/// with whether the effect writes them.
const RESOURCE_SIZE: usize = 48;
const RESOURCE_STATE: usize = 40;
const COMMAND_LIST: usize = 16;
const UPSCALE: [(usize, bool); 7] = [
    (24, false),
    (24 + RESOURCE_SIZE, false),
    (24 + 2 * RESOURCE_SIZE, false),
    (24 + 3 * RESOURCE_SIZE, false),
    (24 + 4 * RESOURCE_SIZE, false),
    (24 + 5 * RESOURCE_SIZE, false),
    (24 + 6 * RESOURCE_SIZE, true),
];
const REACTIVE_MASK: [(usize, bool); 3] = [
    (24, false),
    (24 + RESOURCE_SIZE, false),
    (24 + 2 * RESOURCE_SIZE, true),
];

/// `ffxDispatch(context, desc)`: the title's command list and textures
/// become the host's for the call.
extern "system" fn ffxDispatch(context: *mut *mut c_void, desc: *mut u8) -> u32 {
    let Some(api) = api() else { return ERROR };
    if desc.is_null() {
        return ERROR_PARAMETER;
    }
    note("dispatch", desc);
    // SAFETY: a description: its type first.
    let ty = unsafe { desc.cast::<u64>().read_unaligned() };
    let Some(call) = ProviderCall::new(context, false) else {
        return ERROR_PARAMETER;
    };
    if !matches!(ty, DISPATCH_UPSCALE | DISPATCH_GENERATE_REACTIVE_MASK) {
        // SAFETY: the PC DLL's export; nothing here names console objects.
        return call.enter(0, context, |native| {
            call.trace(0, || unsafe { (api.dispatch)(native, desc) })
        });
    }
    // SAFETY: the command list's word of a dispatch description.
    let list = unsafe { desc.add(COMMAND_LIST).cast::<usize>().read_unaligned() };
    if let Some(ctx) = &call.tracked {
        ctx.event("enqueue", list);
    }
    if external::written_down(list as _) {
        return dispatch_later(api, context, desc, ty, list, call).unwrap_or(ERROR_PARAMETER);
    }
    let mut code = ERROR;
    let mut patches = Patches::default();
    let recorded = external::record(list as *const c_void, |pass| {
        // SAFETY: the dispatch description the title passed.
        code = call.enter(list, context, |native| unsafe {
            dispatch_on(api, native, desc, ty, pass, &mut patches, &call)
        });
    });
    drop(patches);
    if !recorded {
        tracing::warn!("FidelityFX dispatch: the command list is not one of the title's");
        return ERROR_PARAMETER;
    }
    if code != OK && !context::safe() {
        tracing::warn!(code, "ffxDispatch on the host DLL");
    }
    code
}

/// The dispatch on `pass`'s host list: the description's command list and
/// textures become the host's (put back when `patches` is dropped).
///
/// # Safety
/// `desc` is a dispatch description of type `ty`, its words aligned as the C
/// structures are.
unsafe fn dispatch_on(
    api: &Api,
    context: *mut *mut c_void,
    desc: *mut u8,
    ty: u64,
    pass: &mut external::Pass,
    patches: &mut Patches,
    call: &ProviderCall,
) -> u32 {
    let resources: &[(usize, bool)] = if ty == DISPATCH_UPSCALE {
        &UPSCALE
    } else {
        &REACTIVE_MASK
    };
    // SAFETY: as the caller says.
    unsafe {
        let list = desc.add(COMMAND_LIST).cast::<usize>().read_unaligned();
        patches.set(desc.add(COMMAND_LIST).cast(), pass.command_list() as usize);
        let mut states = StatePatches::default();
        if context::safe() {
            let mut textures = Vec::with_capacity(resources.len());
            for &(at, write) in resources {
                let title = desc.add(at).cast::<usize>().read_unaligned();
                if title == 0 {
                    if write || at == 24 || at == 72 || (ty == DISPATCH_UPSCALE && at == 120) {
                        warn_skipped("a required texture is missing");
                        return ERROR_PARAMETER;
                    }
                    continue;
                }
                let Some(texture) = external::ProviderTexture::resolve(title, write) else {
                    warn_skipped(
                        "a backing texture cannot supply the required shader read or unordered access",
                    );
                    return ERROR_PARAMETER;
                };
                textures.push((at, write, texture));
            }
            if let Some((_, _, output)) = textures.last()
                && textures
                    .iter()
                    .any(|(_, write, t)| !*write && t.address() == output.address())
            {
                warn_skipped("the output aliases a shader input");
                return ERROR_PARAMETER;
            }
            for (at, write, texture) in textures {
                pass.prepare(&texture);
                patches.set(desc.add(at).cast(), texture.address());
                states.set(
                    desc.add(at + RESOURCE_STATE).cast(),
                    if write { 2 } else { 4 },
                );
            }
        } else {
            for &(at, write) in resources {
                let slot = desc.add(at).cast::<usize>();
                let title = slot.read_unaligned();
                if title == 0 {
                    continue;
                }
                let declared = desc.add(at + RESOURCE_STATE).cast::<u32>().read_unaligned();
                match pass.texture(title as *const c_void, d3d12_state(declared), write) {
                    Some(host) => patches.set(slot, host as usize),
                    None => {
                        tracing::warn!(slot = at, resource = title, "FidelityFX dispatch: not a texture of the title");
                        return ERROR_PARAMETER;
                    }
                }
            }
        }
        call.keep(pass, list);
        let code = call.trace(list, || (api.dispatch)(context, desc));
        if code != OK && context::safe() {
            warn_skipped("the provider returned an error");
        }
        if code == OK && ty == DISPATCH_UPSCALE {
            // Its render and upscaled sizes (`ffxDispatchDescUpscale`'s words 4..8
            // from +360), for the bench card and the window's caption.
            let word = |i: usize| desc.add(360 + 4 * i).cast::<u32>().read_unaligned();
            victory_gpu::klbf_bench::note_upscale([word(4), word(5)], [word(6), word(7)]);
        }
        if code == OK && ty == DISPATCH_UPSCALE && victory_gpu::framegen::on() {
            prepare_framegen(pass.command_list(), desc);
        }
        code
    }
}

/// The bytes of a dispatch description of type `ty` (`ffx_upscale.h`, SDK
/// 2.4): `ffxDispatchDescUpscale` ends with its flags at +428,
/// `ffxDispatchDescUpscaleGenerateReactiveMask` with its flags at +188.
fn description_bytes(ty: u64) -> Option<usize> {
    match ty {
        DISPATCH_UPSCALE => Some(432),
        DISPATCH_GENERATE_REACTIVE_MASK => Some(192),
        _ => None,
    }
}

/// (`VICTORY_THIN_EXTERNAL=1`, with `VICTORY_THIN=1`) The title's list writes
/// its calls down and has no host list now: the dispatch is written down with
/// it, with copies of the description and of the context's handle, and made
/// on the host list the list is translated into, at its place among its
/// calls. `OK` if so; `None` if it cannot be (switch off, not such a list, a
/// description with more chained to it).
fn dispatch_later(
    api: &'static Api,
    context: *mut *mut c_void,
    desc: *mut u8,
    ty: u64,
    list: usize,
    call: ProviderCall,
) -> Option<u32> {
    let len = description_bytes(ty)?;
    if context.is_null() || !external::written_down(list as *const c_void) {
        return None;
    }
    let resources: &'static [(usize, bool)] = if ty == DISPATCH_UPSCALE { &UPSCALE } else { &REACTIVE_MASK };
    // SAFETY: a description's header: its type, then the next one chained.
    let next = unsafe { desc.add(8).cast::<usize>().read_unaligned() };
    if next != 0 {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!(ty, "FidelityFX dispatch on a thin list with more descriptions chained: not written down"));
        return None;
    }
    // Copied now: the title's description (on its stack) and its context
    // variable may change once the call returns.
    let mut copy = vec![0u64; len.div_ceil(8)];
    // SAFETY: a dispatch description of type `ty` is `len` bytes.
    unsafe { std::ptr::copy_nonoverlapping(desc, copy.as_mut_ptr().cast::<u8>(), len) };
    // SAFETY: the title's context variable, given non-null.
    let safe = call.turn.is_some();
    let handle = if safe { 0 } else { key(context) };
    let mut held = Vec::new();
    if safe {
        for &(at, _) in resources {
            let title = copy[at / 8] as usize;
            if title != 0 {
                // SAFETY: the title supplied the slot for this dispatch and still
                // owns it while enqueueing. Replay takes its own reference here.
                let Some(reference) = (unsafe { external::TextureRef::acquire(title) }) else {
                    warn_skipped("a resource is not a live texture");
                    return Some(ERROR_PARAMETER);
                };
                held.push(reference);
            }
        }
    }
    let deferred = external::record_deferred(list as *const c_void, safe, move |pass| {
        let _held = held;
        let mut copy = copy;
        let mut handle = handle as *mut c_void;
        let mut patches = Patches::default();
        // SAFETY: a copy of the description, aligned; the handle of the
        // title's context, which lives until the title destroys it.
        let code = call.enter(list, &mut handle, |native| unsafe {
            dispatch_on(
                api,
                native,
                copy.as_mut_ptr().cast(),
                ty,
                pass,
                &mut patches,
                &call,
            )
        });
        drop(patches);
        if code != OK && !safe {
            tracing::warn!(code, "ffxDispatch on the host DLL (written down on a thin list)");
        }
    });
    deferred.then_some(OK)
}

/// (`KLBF_FRAMEGEN=1`) The frame generation prepare, on the upscale's host list right
/// after it: the depth and motion vectors it read (already the host textures, in the states the
/// upscale was told and leaves them in), its jitter, motion vector scale, render size, frame time,
/// reset and camera (`ffxDispatchDescUpscale`'s words from +360).
///
/// # Safety
/// `desc` is the upscale description just dispatched, its resources patched to the host's.
unsafe fn prepare_framegen(list: *mut c_void, desc: *mut u8) {
    // SAFETY: as the caller says; `ffx_upscale.h`'s layout.
    unsafe {
        let resource = |at: usize| victory_gpu::framegen::Resource {
            resource: desc.add(at).cast::<*mut c_void>().read_unaligned(),
            description: desc.add(at + 8).cast::<[u32; 8]>().read_unaligned(),
            state: desc.add(at + RESOURCE_STATE).cast::<u32>().read_unaligned(),
        };
        let word = |i: usize| desc.add(360 + 4 * i).cast::<u32>().read_unaligned();
        let float = |i: usize| f32::from_bits(word(i));
        victory_gpu::framegen::prepare(
            list,
            resource(UPSCALE[1].0),
            resource(UPSCALE[2].0),
            [float(0), float(1)],
            [float(2), float(3)],
            [word(4), word(5)],
            float(10),
            desc.add(408).read() != 0,
            [float(13), float(14), float(15), float(16)],
        );
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "fidelityfx",
        dlls: &DLLS,
        exports: vec![
            crate::hle_export!(ffxCreateContext),
            crate::hle_export!(ffxDestroyContext),
            crate::hle_export!(ffxConfigure),
            crate::hle_export!(ffxQuery),
            crate::hle_export!(ffxDispatch),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC FSR DLL that cannot load turns FSR and frame generation off for the run: the
    /// title keeps its own upscaler.
    #[test]
    fn fsr_that_cannot_start_falls_back_to_the_titles_upscaler() {
        // SAFETY: this test alone sets these variables.
        unsafe {
            std::env::set_var(VARIABLE, r"C:\nowhere\amd_fidelityfx_upscaler_dx12.dll");
            std::env::set_var("KLBF_X_FSR", "1");
            std::env::set_var("KLBF_FRAMEGEN", "1");
            std::env::set_var("VIVID_FSR_DLL", r"C:\nowhere\amd_fidelityfx_upscaler_dx12.dll");
            std::env::set_var("VIVID_X_FSR", "1");
            std::env::set_var("VIVID_FRAMEGEN", "1");
        }
        check_at_start();
        assert!(!enabled());
        assert!(
            victory_core::env::var_os("KLBF_X_FSR").is_none()
                && victory_core::env::var_os("KLBF_FRAMEGEN").is_none()
        );
    }

    #[test]
    fn states_map_to_d3d12() {
        // The FidelityFX API's layout (`FfxApiResourceState`).
        assert_eq!(d3d12_state_in(0, false), 0);
        assert_eq!(d3d12_state_in(1, false), 0, "COMMON");
        assert_eq!(d3d12_state_in(1 << 1, false), 0x8, "UNORDERED_ACCESS");
        assert_eq!(d3d12_state_in(0xc, false), 0xc0, "PIXEL_COMPUTE_READ, the title's colour");
        assert_eq!(d3d12_state_in((1 << 4) | (1 << 2), false), 0x840, "GENERIC_READ");
        assert_eq!(d3d12_state_in(1 << 7, false), 0, "PRESENT");
        assert_eq!(d3d12_state_in(1 << 8, false), 0x4, "RENDER_TARGET");
        // The older SDK's layout (`KLBF_VE_FFX_STATES_OLD=1`), as before.
        assert_eq!(d3d12_state_in(1, true), 0x8);
        assert_eq!(d3d12_state_in((1 << 1) | (1 << 2), true), 0xc0);
        assert_eq!(d3d12_state_in((1 << 3) | (1 << 1), true), 0x840);
    }

    #[test]
    fn the_jitter_phase_count_is_never_zero() {
        assert_eq!(jitter_phase_count(1920, 3840), 32, "scale 0.5");
        assert_eq!(jitter_phase_count(960, 1920), 32, "Series S at 0.5, where the PC DLL said 0");
        assert_eq!(jitter_phase_count(1706, 2560), 18, "quality, 1440p");
        assert_eq!(jitter_phase_count(1280, 1920), 18, "Series S, 2/3");
        assert_eq!(jitter_phase_count(2560, 2560), 8, "native");
        assert_eq!(jitter_phase_count(0, 2560), 8);
        assert_eq!(jitter_phase_count(4000, 100), 1);
    }

    #[test]
    fn the_query_is_answered_here() {
        let mut count = 0i32;
        let mut desc = [0u8; 32];
        desc[..8].copy_from_slice(&QUERY_JITTER_PHASE_COUNT.to_le_bytes());
        desc[16..20].copy_from_slice(&1920u32.to_le_bytes());
        desc[20..24].copy_from_slice(&3840u32.to_le_bytes());
        desc[24..].copy_from_slice(&(&raw mut count as usize).to_le_bytes());
        assert_eq!(ffxQuery(std::ptr::null_mut(), desc.as_mut_ptr()), OK);
        assert_eq!(count, 32);
    }

    /// The copy a thin list keeps holds every word a dispatch reads: the
    /// resources, the words from +360 (sizes, camera at +412..+428) and the
    /// reset flag at +408; and nothing is copied for other types.
    #[test]
    fn a_written_down_description_holds_what_the_dispatch_reads() {
        let upscale = description_bytes(DISPATCH_UPSCALE).unwrap();
        assert!(UPSCALE.iter().all(|&(at, _)| at + RESOURCE_SIZE <= 360));
        assert!(360 + 4 * 17 <= upscale && 409 <= upscale);
        let mask = description_bytes(DISPATCH_GENERATE_REACTIVE_MASK).unwrap();
        assert!(REACTIVE_MASK.iter().all(|&(at, _)| at + RESOURCE_SIZE <= mask));
        assert_eq!(description_bytes(QUERY_JITTER_PHASE_COUNT), None);
    }

    #[test]
    fn patches_are_put_back() {
        let mut words = [1usize, 2];
        {
            let mut p = Patches::default();
            // SAFETY: aligned words of a local array.
            unsafe {
                p.set(&mut words[0], 9);
                p.set(&mut words[0], 10);
                p.set(&mut words[1], 7);
            }
            assert_eq!(words, [10, 7]);
        }
        assert_eq!(words, [1, 2]);
    }
}
