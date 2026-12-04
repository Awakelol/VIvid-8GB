//! The
//! title's output size on the Series X profile: `KLBF_X_OUTPUT=<w>x<h>`
//! (alias `VICTORY_OUTPUT`) and its render scale `KLBF_X_RENDER_SCALE`
//! (alias `VICTORY_RENDER_SCALE`), each off without it. The title then renders to
//! that size itself (its own upscaler at 2/3 of it, or `KLBF_X_RENDER_SCALE`) and presents it; the
//! window scales it. Each place is compared byte for byte first and left
//! alone, said so, if it differs (another build of the title).
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! its settings' output size (`video/resolutionFullscreen`, 3840x2160 as a
//! Series X wrote it; live at +0x204/+0x208) is applied by +0x22434a0: from
//! +0x224352b it hands it to +0x2478130, the one writer of the screen size
//! (+0xa9438cc/+0xa9438d0), and when the height changes calls +0xd8c3a0.
//! The back buffers (+0x247ad10) follow. The modes it matches against are
//! its own (+0x615c0c0), not the DXGI output's. Here that block becomes:
//! write the size asked for into the settings, then the title's own
//! else-path. The back buffers' pool (64 MB on Series X) is checked to be
//! used up but for 2 MB (+0x247af25, an `int3`); for another size that
//! check is jumped over.
//!
//! Series S keeps two 4K legacy UI surfaces alongside two output-sized
//! surfaces. For 1440p and 4K output, `VICTORY_S_OUTPUT_FIX=1` enlarges
//! its back buffer pool so all four fit. At 4K, it also gives the graphics
//! arena and aliased render-target pool their Series X sizes.
//!
//! (ours, 27/11) `KLBF_X_FSR=1`: AMD FSR on Series X. The title's upscaler
//! picker (+0x7e93f0) returns 6, its own upscaler, except on Series S, 7,
//! FidelityFX; it is made to return 7, so the title's FidelityFX calls go to
//! the PC FSR DLL (`VICTORY_FSR_DLL`, the redirect in victory-hle). Without
//! that DLL nothing is patched: the console's own upscaler DLL only knows a
//! 1920x1080 output and stops the title. FidelityFX's render scale
//! (+0x28ef680: 1.0 on Series X, 2/3 on Series S) becomes
//! `KLBF_X_FSR_QUALITY`'s, AMD's presets: quality 1/1.5 (default), balanced 1/1.7,
//! performance 1/2, ultraperformance 1/3 (no native AA, 1.0: see below). At 1.0 the Series X memory plan overflows. The picker
//! and scale hooks use title-specific sites and codes.

/// What a site's patch came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    Done,
    Differs,
    Failed(&'static str),
}

/// Sizes the title has a display mode for (its own list, +0x615c0c0).
pub const MODES: [(u32, u32); 5] = [(1280, 720), (1664, 936), (1920, 1080), (2560, 1440), (3840, 2160)];

/// `KLBF_X_OUTPUT=<w>x<h>` (or `VICTORY_OUTPUT`): one of [`MODES`]. `None` if unset or not one
/// (said why).
pub fn asked_output() -> Option<(u32, u32)> {
    let spec = victory_core::env::var_with_fallback("KLBF_X_OUTPUT", "VICTORY_OUTPUT").ok()?;
    let size = parse_output(&spec);
    if size.is_none() {
        eprintln!("KLBF: KLBF_X_OUTPUT={spec}: expected one of the title's modes: 1920x1080, 2560x1440, 1280x720, 1664x936, 3840x2160");
    }
    size
}

/// `KLBF_X_RENDER_SCALE=<s>` (alias `VICTORY_RENDER_SCALE`), 0.5 to 1.0:
/// the title's own upscaler's scale (Series X; 2/3 without it, so 1280x720
/// for a 1920x1080 output, 1920x1080 at 1.0). Tested upstream at 1.0 (run
/// res-4); below 2/3 the title's largest render size (+0x94) stays at 2/3.
pub fn asked_render_scale() -> Option<f32> {
    let spec =
        victory_core::env::var_with_fallback("KLBF_X_RENDER_SCALE", "VICTORY_RENDER_SCALE").ok()?;
    let scale = parse_render_scale(&spec);
    if scale.is_none() {
        eprintln!("KLBF: KLBF_X_RENDER_SCALE={spec}: expected 0.5 to 1.0");
    }
    scale
}

pub fn parse_render_scale(spec: &str) -> Option<f32> {
    spec.trim().parse::<f32>().ok().filter(|s| (0.5..=1.0).contains(s))
}

/// `KLBF_X_FSR=1`: FidelityFX's render scale for `KLBF_X_FSR_QUALITY`
/// (said why if it is not one), or `None` without it. Needs the PC FSR DLL
/// (`VICTORY_FSR_DLL`); without it, said so and `None`.
pub fn asked_fsr() -> Option<f32> {
    if victory_core::env::var_os("KLBF_X_FSR").is_none_or(|v| v != "1") {
        return None;
    }
    if victory_core::env::var_os("VICTORY_FSR_DLL").is_none_or(|v| v.is_empty()) {
        eprintln!("KLBF: KLBF_X_FSR=1 needs VICTORY_FSR_DLL (the PC amd_fidelityfx_upscaler_dx12.dll); not patched");
        return None;
    }
    let quality = victory_core::env::var("KLBF_X_FSR_QUALITY").unwrap_or_default();
    let scale = fsr_scale(&quality);
    if scale.is_none() {
        eprintln!("KLBF: KLBF_X_FSR_QUALITY={quality}: expected quality, balanced, performance or ultraperformance; quality used");
    }
    Some(scale.unwrap_or(1.0 / 1.5))
}

/// AMD's render scale of an FSR quality mode (empty: quality).
pub fn fsr_scale(quality: &str) -> Option<f32> {
    match quality.trim().to_ascii_lowercase().as_str() {
        "" | "quality" => Some(1.0 / 1.5),
        "balanced" => Some(1.0 / 1.7),
        "performance" => Some(0.5),
        "ultraperformance" | "ultra performance" => Some(1.0 / 3.0),
        _ => None,
    }
}

pub fn parse_output(spec: &str) -> Option<(u32, u32)> {
    let (w, h) = spec.trim().split_once(['x', 'X'])?;
    let size = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    MODES.contains(&size).then_some(size)
}

/// A place to change: its offset in the image and the bytes there
/// (compared first; the replacement is at most as long).
pub struct Site {
    pub at: usize,
    pub what: &'static str,
    pub bytes: &'static [u8],
}

/// The screen size setter, its screen height, and what +0x22434a0 calls when
/// the height changed.
pub const SET_SCREEN_SIZE: usize = 0x2478130;
pub const SCREEN_HEIGHT: usize = 0xa9438d0;
pub const HEIGHT_CHANGED: usize = 0xd8c3a0;

/// +0x22434a0 from +0x224352b to +0x2243568: the settings' size handed to
/// the screen size.
pub const OUTPUT: Site = Site {
    at: 0x224352b,
    what: "settings' output size applied",
    bytes: &[
        0x8b, 0x0d, 0x9b, 0x03, 0x70, 0x08, // mov ecx, [+0xa9438cc]
        0x8b, 0x86, 0x04, 0x02, 0x00, 0x00, // mov eax, [rsi+204h]
        0x39, 0xc1, 0x75, 0x0d, // cmp ecx, eax ; jne
        0x8b, 0x96, 0x08, 0x02, 0x00, 0x00, // mov edx, [rsi+208h]
        0xe8, 0xea, 0x4b, 0x23, 0x00, 0xeb, 0x20, // call +0x2478130 ; jmp +0x2243568
        0x8b, 0xbe, 0x08, 0x02, 0x00, 0x00, // mov edi, [rsi+208h]
        0x8b, 0x2d, 0x7c, 0x03, 0x70, 0x08, // mov ebp, [+0xa9438d0]
        0x89, 0xc1, 0x89, 0xfa, // mov ecx, eax ; mov edx, edi
        0xe8, 0xd3, 0x4b, 0x23, 0x00, // call +0x2478130
        0x39, 0xfd, 0x74, 0x07, 0xb1, 0x01, // cmp ebp, edi ; je ; mov cl, 1
        0xe8, 0x38, 0x8e, 0xb4, 0xfe, // call +0xd8c3a0
    ],
};

/// +0x247ad10, after the back buffers are made in their pool (64 MB on
/// Series X, 82 MB on Series S, from +0x247ad45): `int3` unless less than
/// 2 MB of the pool is left over. Sized for 3840x2160; at 1920x1080 49 MB
/// are left (run res-1 stopped here). With another output size the check
/// becomes a jump over the `int3`; the pool stays as large.
pub const POOL_CHECK: Site = Site {
    at: 0x247af25,
    what: "back buffer pool's left-over check",
    bytes: &[0x48, 0x3d, 0xff, 0xff, 0x1f, 0x00, 0x76, 0x01, 0xcc], // cmp rax, 1FFFFFh ; jbe +1 ; int3
};

/// The Series S pool size in EAX, selected by the later CMOVNE. Check
/// the stock Series X size and the allocator setup around it as well.
#[cfg(windows)]
const SERIES_S_POOL: Site = Site {
    at: 0x247ad45,
    what: "Series S back buffer pool size",
    bytes: &[
        0xb8, 0x00, 0x00, 0x20, 0x05, // mov eax, 82 MiB
        0xb9, 0x00, 0x00, 0x00, 0x04, // mov ecx, 64 MiB
        0x48, 0x8d, 0x15, 0x0a, 0x7d, 0x22, 0x03, // lea rdx, [pool allocator]
        0x49, 0x89, 0xf8, // mov r8, rdi
        0x48, 0x0f, 0x45, 0xc8, // cmovne rcx, rax
        0x48, 0x89, 0x4f, 0x08, // mov [rdi+8], rcx
    ],
};

// From dexyl7's c6ef94f34 and 5ffcf314c. The aliased render-target
// pool draws from arena 2, so the 4K output needs room in both.
#[cfg(windows)]
const SERIES_S_GRAPHICS_ARENA: Site = Site {
    at: 0x6186268,
    what: "Series S graphics arena size",
    bytes: &0x4fd0_0000u64.to_le_bytes(), // 1,277 MiB
};

#[cfg(windows)]
const SERIES_S_TARGET_POOL: Site = Site {
    at: 0x1d488ac,
    what: "Series S aliased render-target pool size",
    bytes: &[0xb8, 0x90, 0x12, 0x00, 0x00], // mov eax, 297 MiB in 64 KiB pages
};

#[cfg(any(windows, test))]
fn series_s_pool_mib(output: (u32, u32)) -> Option<u32> {
    // Two legacy 4K surfaces at 510 64 KiB tiles each, plus two output
    // surfaces (240 tiles at 1440p, 510 at 4K), rounded up to MiB.
    let output_tiles = match output {
        (2560, 1440) => 240,
        (3840, 2160) => 510,
        _ => return None,
    };
    Some(((510u32 + output_tiles) * 2).div_ceil(16))
}

/// What goes at [`POOL_CHECK`]: `jmp +1` in place of `jbe +1`.
pub fn pool_check_code() -> Vec<u8> {
    let mut c = POOL_CHECK.bytes[..8].to_vec();
    c[6] = 0xeb;
    c
}

/// The title's own upscaler, its method +0x28f1e70: `mov dword [rcx+90h],
/// 2/3` (the scale +0x7e9440 renders at).
pub const OWN_SCALE: Site = Site {
    at: 0x28f1e78,
    what: "the title's own upscaler's render scale",
    bytes: &[0xc7, 0x81, 0x90, 0x00, 0x00, 0x00, 0xab, 0xaa, 0x2a, 0x3f],
};

/// What goes at [`OWN_SCALE`] for `scale`.
pub fn own_scale_code(scale: f32) -> Vec<u8> {
    let mut c = OWN_SCALE.bytes[..6].to_vec();
    c.extend(scale.to_le_bytes());
    c
}

/// FidelityFX's render size method, +0x28ef680, and its padding: the scale
/// is 1.0 (+0x5fc6ed8) or, on Series S, 2/3 (+0x615d95c), loaded at +0x28
/// and +0x32.
pub const FFX_SCALE: Site = Site {
    at: 0x28ef680,
    what: "FidelityFX's render scale",
    bytes: &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x44, 0x89, 0xcb, 0x4c, 0x89, 0xc6, 0x48, 0x89, 0xd7, 0x49, 0x89,
        0xce, 0xe8, 0xa6, 0x5a, 0x78, 0xfd, 0x0f, 0xb6, 0xc0, 0x41, 0x89, 0x86, 0x90, 0x00, 0x00, 0x00, 0x84, 0xc0, 0x75, 0x0a,
        0xc5, 0xfa, 0x10, 0x05, 0x28, 0x78, 0x6d, 0x03, 0xeb, 0x08, 0xc5, 0xfa, 0x10, 0x05, 0xa2, 0xe2, 0x86, 0x03, 0xc5, 0xf2,
        0x2a, 0x54, 0x24, 0x70, 0xc5, 0xf2, 0x2a, 0xcb, 0xc5, 0xfa, 0x59, 0xc9, 0xc5, 0xfa, 0x2c, 0xc1, 0x89, 0x07, 0xc5, 0xfa,
        0x59, 0xc2, 0xc5, 0xfa, 0x2c, 0xc0, 0x89, 0x06, 0x48, 0x83, 0xc4, 0x28, 0x5b, 0x5f, 0x5e, 0x41, 0x5e, 0xc3, 0xcc, 0xcc,
        0xcc, 0xcc, 0xcc, 0xcc,
    ],
};

/// What goes at [`FFX_SCALE`] for `scale`: both loads read `scale`, written
/// into the padding at +0x64.
pub fn ffx_scale_code(scale: f32) -> Vec<u8> {
    const LOADS: [usize; 2] = [0x28, 0x32];
    const SLOT: usize = 0x64;
    let mut c = FFX_SCALE.bytes.to_vec();
    c[SLOT..SLOT + 4].copy_from_slice(&scale.to_le_bytes());
    for l in LOADS {
        c[l + 4..l + 8].copy_from_slice(&((SLOT - (l + 8)) as i32).to_le_bytes());
    }
    c
}

/// The upscaler picker, +0x7e93f0, to its first `ret`: 7 (FidelityFX) on
/// Series S, else 6 (the title's own).
pub const PICKER: Site = Site {
    at: 0x7e93f0,
    what: "upscaler picker",
    bytes: &[
        0x48, 0x83, 0xec, 0x28, 0x80, 0x3d, 0x6d, 0xf0, 0x3a, 0x07, 0x00, 0x75, 0x09, 0x83, 0x3d, 0x68, 0xf0, 0x3a, 0x07, 0x00,
        0x74, 0x28, 0xe8, 0x35, 0xbd, 0x88, 0xff, 0x8a, 0x0d, 0x5b, 0xf0, 0x3a, 0x07, 0x80, 0xe1, 0x40, 0x80, 0xf9, 0x01, 0xb9,
        0x07, 0x00, 0x00, 0x00, 0x83, 0xd9, 0x00, 0x84, 0xc0, 0xb8, 0x06, 0x00, 0x00, 0x00, 0x0f, 0x45, 0xc1, 0x48, 0x83, 0xc4,
        0x28, 0xc3,
    ],
};

/// The picker's FidelityFX answer.
pub const FIDELITYFX: u32 = 7;
#[cfg(windows)]
const BUILT_IN: u32 = 6;

/// `mov eax, kind ; ret`.
pub fn picker_code(kind: u32) -> Vec<u8> {
    let mut c = vec![0xb8];
    c.extend(kind.to_le_bytes());
    c.push(0xc3);
    c
}

/// `rel32` from the end of an instruction at image offset `next` to `to`.
fn rel(to: usize, next: usize) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

/// What goes at [`OUTPUT`] for `width` x `height` (the same length).
pub fn output_code(width: u32, height: u32) -> Vec<u8> {
    let at = OUTPUT.at;
    let mut c = Vec::with_capacity(OUTPUT.bytes.len());
    c.push(0xb8); // mov eax, width
    c.extend(width.to_le_bytes());
    c.extend([0x89, 0x86, 0x04, 0x02, 0x00, 0x00]); // mov [rsi+204h], eax
    c.push(0xbf); // mov edi, height
    c.extend(height.to_le_bytes());
    c.extend([0x89, 0xbe, 0x08, 0x02, 0x00, 0x00]); // mov [rsi+208h], edi
    c.extend([0x8b, 0x2d]); // mov ebp, [screen height]
    c.extend(rel(SCREEN_HEIGHT, at + c.len() + 4));
    c.extend([0x89, 0xc1, 0x89, 0xfa]); // mov ecx, eax ; mov edx, edi
    c.push(0xe8); // call the setter
    c.extend(rel(SET_SCREEN_SIZE, at + c.len() + 4));
    let end = OUTPUT.bytes.len();
    c.extend([0x39, 0xfd, 0x74, (end - (c.len() + 4)) as u8]); // cmp ebp, edi ; je end
    c.extend([0xb1, 0x01, 0xe8]); // mov cl, 1 ; call
    c.extend(rel(HEIGHT_CHANGED, at + c.len() + 4));
    c.extend([0xeb, (end - (c.len() + 2)) as u8]); // jmp end
    c.resize(end, 0xcc);
    c
}

/// Compares `site`'s bytes in the image of `size` bytes at `base`.
///
/// # Safety
/// The image is mapped.
pub unsafe fn matches(base: usize, size: usize, site: &Site) -> Patched {
    if site.at.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
        return Patched::Failed("outside the image");
    }
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) };
    if there == site.bytes { Patched::Done } else { Patched::Differs }
}

/// Writes `code` over `site` if its bytes are the expected ones.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn write(base: usize, size: usize, site: &Site, code: &[u8]) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if code.len() > site.bytes.len() {
        return Patched::Failed("replacement longer than the bytes compared");
    }
    // SAFETY: the caller's promise.
    let found = unsafe { matches(base, size, site) };
    if found != Patched::Done {
        return found;
    }
    let at = base + site.at;
    let mut old = 0;
    // SAFETY: inside the image (checked); made writable for this and put
    // back; nothing runs it yet.
    unsafe {
        if VirtualProtect(at as *const _, code.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Patched::Failed("Windows would not make it writable");
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
        VirtualProtect(at as *const _, code.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len());
    }
    Patched::Done
}

/// Applies what the switches ask for; a line each in the log and on
/// standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, series_s: bool) -> anyhow::Result<()> {
    let mut asked: Vec<(&Site, Vec<u8>, String)> = Vec::new();
    let mut required = 0;
    if let Some((w, h)) = asked_output() {
        let pool_mib = series_s_pool_mib((w, h)).filter(|_| {
            series_s && victory_core::env::var_os("VICTORY_S_OUTPUT_FIX").is_some_and(|v| v == "1")
        });
        if let Some(mib) = pool_mib {
            let mut code = SERIES_S_POOL.bytes[..5].to_vec();
            code[1..].copy_from_slice(&(mib << 20).to_le_bytes());
            asked.push((&SERIES_S_POOL, code, format!("{mib} MiB")));
            if (w, h) == (3840, 2160) {
                asked.push((
                    &SERIES_S_GRAPHICS_ARENA,
                    0x8970_0000u64.to_le_bytes().to_vec(),
                    "2199 MiB".into(),
                ));
                asked.push((
                    &SERIES_S_TARGET_POOL,
                    vec![0xb8, 0x60, 0x2c, 0x00, 0x00], // mov eax, 710 MiB in 64 KiB pages
                    "710 MiB".into(),
                ));
            }
        }
        asked.push((&OUTPUT, output_code(w, h), format!("{w}x{h}")));
        if pool_mib.is_some() {
            required = asked.len();
            for (site, _, _) in &asked {
                // SAFETY: the caller's promise. Check every required site before writing.
                let found = unsafe { matches(base, size, site) };
                anyhow::ensure!(
                    found == Patched::Done,
                    "VICTORY_S_OUTPUT_FIX: {} at title+{:#x}: {found:?}",
                    site.what,
                    site.at
                );
            }
        } else if (w, h) != (3840, 2160) {
            asked.push((&POOL_CHECK, pool_check_code(), format!("{w}x{h}")));
        }
    }
    if let Some(s) = asked_render_scale() {
        asked.push((&OWN_SCALE, own_scale_code(s), format!("{s}")));
    }
    if let Some(s) = asked_fsr() {
        // Both or neither: FidelityFX at Series X's scale 1.0 overflows its memory plan.
        // SAFETY: the caller's promise.
        let found = unsafe { [matches(base, size, &FFX_SCALE), matches(base, size, &PICKER)] };
        if found == [Patched::Done; 2] {
            asked.push((&FFX_SCALE, ffx_scale_code(s), format!("{s}")));
            asked.push((&PICKER, picker_code(FIDELITYFX), format!("returns {FIDELITYFX}")));
        } else {
            tracing::warn!(?found, "KLBF_X_FSR: not patched, the title's bytes are not the ones expected (another build?)");
            println!("resolution: KLBF_X_FSR not applied (scale site {:?}, picker site {:?})", found[0], found[1]);
        }
    } else if series_s
        && victory_core::settings::enabled()
        && (victory_core::env::var_os(victory_core::settings::FSR).is_some()
            || victory_core::env::var_os(victory_core::settings::S_OUTPUT_FIX)
                .is_some_and(|v| v == "1"))
    {
        // The profile normally selects FidelityFX itself. Use the built-in scaler
        // when the menu requests Off or when its PC FidelityFX mode is unavailable.
        asked.push((&PICKER, picker_code(BUILT_IN), "built-in upscaler".into()));
    }
    for (index, (site, code, value)) in asked.into_iter().enumerate() {
        // SAFETY: the caller's promise.
        let done = unsafe { write(base, size, site, &code) };
        let offset = format!("{:#x}", site.at);
        match done {
            Patched::Done => tracing::info!(site = %offset, what = site.what, value, "resolution: patched"),
            Patched::Differs => tracing::warn!(site = %offset, what = site.what, "resolution: not patched, the title's bytes there are not the ones expected (another build?)"),
            Patched::Failed(why) => tracing::warn!(site = %offset, what = site.what, why, "resolution: not patched"),
        }
        println!("resolution: {} ({value}) at title+{offset}: {done:?}", site.what);
        if index < required {
            anyhow::ensure!(
                done == Patched::Done,
                "VICTORY_S_OUTPUT_FIX: {} patch at title+{offset}: {done:?}",
                site.what
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_s_large_output_pool_fits_both_surface_pairs() {
        assert_eq!(series_s_pool_mib((1920, 1080)), None);
        assert_eq!(series_s_pool_mib((2560, 1440)), Some(94));
        assert_eq!(series_s_pool_mib((3840, 2160)), Some(128));
    }

    #[test]
    fn switches_parse() {
        assert_eq!(parse_output("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_output(" 2560X1440 "), Some((2560, 1440)));
        assert_eq!(parse_output("1600x900"), None);
        assert_eq!(parse_output("1080p"), None);
        assert_eq!(parse_render_scale("0.67"), Some(0.67));
        assert_eq!(parse_render_scale("1"), Some(1.0));
        assert_eq!(parse_render_scale("0.4"), None);
        assert_eq!(parse_render_scale("1.5"), None);
    }

    /// The calls and loads in the bytes compared are the ones the
    /// replacement keeps.
    #[test]
    fn the_output_block_is_the_titles() {
        let b = OUTPUT.bytes;
        assert_eq!(b.len(), 61);
        let target = |op_end: usize| (OUTPUT.at + op_end) as i64 + i64::from(i32::from_le_bytes(b[op_end - 4..op_end].try_into().unwrap()));
        assert_eq!(target(27), SET_SCREEN_SIZE as i64);
        assert_eq!(target(50), SET_SCREEN_SIZE as i64);
        assert_eq!(target(61), HEIGHT_CHANGED as i64);
        assert_eq!(target(41), SCREEN_HEIGHT as i64);
        assert_eq!(target(6), (SCREEN_HEIGHT - 4) as i64, "the width before it");
        // jne to the else path at 29; jmp +0x20 and je +7 both land at the end.
        assert_eq!((b[14], 16 + b[15] as usize), (0x75, 29));
        assert_eq!((b[27], 29 + b[28] as usize), (0xeb, 61));
        assert_eq!((b[52], 54 + b[53] as usize), (0x74, 61));
    }

    #[test]
    fn the_output_code_keeps_the_titles_else_path() {
        let c = output_code(1920, 1080);
        assert_eq!(c.len(), OUTPUT.bytes.len());
        assert_eq!(c[0], 0xb8);
        assert_eq!(c[1..5], 1920u32.to_le_bytes());
        assert_eq!(c[5..11], [0x89, 0x86, 0x04, 0x02, 0x00, 0x00]);
        assert_eq!(c[12..16], 1080u32.to_le_bytes());
        assert_eq!(c[16..22], [0x89, 0xbe, 0x08, 0x02, 0x00, 0x00]);
        let target = |op_end: usize| (OUTPUT.at + op_end) as i64 + i64::from(i32::from_le_bytes(c[op_end - 4..op_end].try_into().unwrap()));
        assert_eq!(c[22..24], [0x8b, 0x2d]);
        assert_eq!(target(28), SCREEN_HEIGHT as i64);
        assert_eq!(c[32], 0xe8);
        assert_eq!(target(37), SET_SCREEN_SIZE as i64);
        assert_eq!(c[37..40], [0x39, 0xfd, 0x74]);
        assert_eq!(41 + c[40] as usize, 61, "je lands at the end");
        assert_eq!(c[43], 0xe8);
        assert_eq!(target(48), HEIGHT_CHANGED as i64);
        assert_eq!(c[48], 0xeb);
        assert_eq!(50 + c[49] as usize, 61, "jmp lands at the end");
        assert!(c[50..].iter().all(|&x| x == 0xcc));
    }

    #[test]
    fn the_pool_check_and_scale_codes() {
        let own = own_scale_code(0.5);
        assert_eq!(own[..6], OWN_SCALE.bytes[..6]);
        assert_eq!(own[6..], 0.5f32.to_le_bytes());
        assert_eq!(OWN_SCALE.bytes[6..], (2.0f32 / 3.0).to_le_bytes());
        assert_eq!(pool_check_code(), [0x48, 0x3d, 0xff, 0xff, 0x1f, 0x00, 0xeb, 0x01]);
    }

    #[test]
    fn fsr_quality_modes() {
        assert_eq!(fsr_scale(""), Some(1.0 / 1.5));
        assert_eq!(fsr_scale("Quality"), Some(1.0 / 1.5));
        assert_eq!(fsr_scale("balanced"), Some(1.0 / 1.7));
        assert_eq!(fsr_scale(" performance "), Some(0.5));
        assert_eq!(fsr_scale("UltraPerformance"), Some(1.0 / 3.0));
        assert_eq!(fsr_scale("native"), None, "1.0 overflows the Series X memory plan");
        assert_eq!(fsr_scale("ultra"), None);
        // 2560x1440 in quality renders 1706x960 (the method truncates).
        assert_eq!((2560.0 * fsr_scale("quality").unwrap()) as u32, 1706);
    }

    /// The picker returns 6 or 7 in the bytes compared; the replacement is
    /// `mov eax, 7 ; ret`, no longer than them.
    #[test]
    fn the_picker_and_its_code() {
        let b = PICKER.bytes;
        assert_eq!(b.len(), 62);
        assert_eq!(b[39..44], [0xb9, 7, 0, 0, 0], "mov ecx, 7 (FidelityFX)");
        assert_eq!(b[49..54], [0xb8, 6, 0, 0, 0], "mov eax, 6 (its own)");
        assert_eq!(b[60..], [0x28, 0xc3], "add rsp, 28h ; ret");
        assert_eq!(picker_code(FIDELITYFX), [0xb8, 7, 0, 0, 0, 0xc3]);
    }

    #[test]
    fn the_ffx_scale_code() {
        let ffx = ffx_scale_code(0.75);
        assert_eq!(ffx.len(), FFX_SCALE.bytes.len());
        assert_eq!(FFX_SCALE.bytes[0x64..0x68], [0xcc; 4], "padding where the scale goes");
        assert_eq!(ffx[0x64..0x68], 0.75f32.to_le_bytes());
        for at in [0x28, 0x32] {
            assert_eq!(ffx[at..at + 4], [0xc5, 0xfa, 0x10, 0x05], "vmovss xmm0, [rip+d]");
            let disp = i32::from_le_bytes(ffx[at + 4..at + 8].try_into().unwrap());
            assert_eq!(at as i32 + 8 + disp, 0x64);
        }
        // Only the two displacements and the padding change.
        let changed: Vec<usize> = (0..ffx.len()).filter(|&i| ffx[i] != FFX_SCALE.bytes[i]).collect();
        assert!(changed.iter().all(|&i| (0x2c..0x30).contains(&i) || (0x36..0x3a).contains(&i) || (0x64..0x68).contains(&i)));
    }

    #[cfg(windows)]
    #[test]
    fn a_site_is_written_only_over_its_bytes() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, VirtualAlloc, VirtualFree};
        // SAFETY: fresh memory of our own, read-only to code as the image's is.
        unsafe {
            let place = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, 0x40) as *mut u8;
            assert!(!place.is_null());
            let site = Site { at: 0x100, what: "test", bytes: POOL_CHECK.bytes };
            std::ptr::copy_nonoverlapping(site.bytes.as_ptr(), place.add(0x100), site.bytes.len());
            let mut old = 0;
            windows_sys::Win32::System::Memory::VirtualProtect(place.cast(), 0x1000, PAGE_EXECUTE_READ, &mut old);
            assert_eq!(write(place as usize, 0x1000, &site, &pool_check_code()), Patched::Done);
            assert_eq!(*place.add(0x106), 0xeb);
            // Already changed: its bytes differ now, nothing is written again.
            assert_eq!(write(place as usize, 0x1000, &site, &pool_check_code()), Patched::Differs);
            let far = Site { at: 0xffa, what: "test", bytes: POOL_CHECK.bytes };
            assert!(matches!(write(place as usize, 0x1000, &far, &pool_check_code()), Patched::Failed(_)));
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
