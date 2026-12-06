//! Local, build-matched notifications of physical chunk lifetimes.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::sync::OnceLock;
use victory_gpu::finals::{self, Class};
use victory_loader::{
    LoadedImage,
    callhook::{self, EntryHook, Regs},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Site {
    rva: usize,
    bytes: Vec<u8>,
    displacement: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    virtual_count: usize,
    physical_count: usize,
    records: usize,
    stride: usize,
    address: usize,
    length: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    blake3: String,
    windows: [usize; 3],
    layout: Layout,
    place: Site,
    release: Site,
    release_map: Site,
}

struct ContextData {
    windows: [usize; 3],
    layout: Layout,
}
static CONTEXT: OnceLock<ContextData> = OnceLock::new();

impl ContextData {
    // SAFETY: map and its records are live for this callback. Field offsets
    // and the call ABI come from trusted local data for the matched image.
    unsafe fn chunks(&self, map: *const u8, mut visit: impl FnMut(usize, usize)) {
        if map.is_null() {
            return;
        }
        let l = &self.layout;
        unsafe {
            let first = map.add(l.virtual_count).read() as usize;
            let count = map.add(l.physical_count).read() as usize;
            for i in first..first + count {
                let rec = map.add(l.records + i * l.stride);
                let at = rec.add(l.address).cast::<usize>().read_unaligned();
                let len = rec.add(l.length).cast::<usize>().read_unaligned();
                if at != 0 {
                    visit(at, len);
                }
            }
        }
    }
}

unsafe extern "C" fn placed(regs: *mut Regs) {
    let Some(c) = CONTEXT.get() else { return };
    // SAFETY: validated image globals, and a live map passed in the first argument.
    unsafe {
        let [cpu, size, gpu] = c.windows.map(|a| (a as *const usize).read_volatile());
        c.chunks((*regs).rcx as *const u8, |at, len| {
            let bound = match at.checked_sub(cpu) {
                Some(delta) if delta < size && len <= size - delta => gpu.checked_add(delta),
                _ if at.saturating_add(len) <= cpu || at >= cpu.saturating_add(size) => Some(at),
                _ => None,
            };
            if let Some(bound) = bound {
                finals::placed(Class::Streamed, at, bound, len);
            } else {
                finals::released(at, len);
            }
        });
    }
}
unsafe extern "C" fn released(regs: *mut Regs) {
    // SAFETY: saved arguments at entry, before the allocator can reuse the chunk.
    let r = unsafe { &*regs };
    if r.r8 as u8 != 0 {
        finals::released(r.rcx as usize, r.rdx as usize);
    }
}
unsafe extern "C" fn map_released(regs: *mut Regs) {
    if let Some(c) = CONTEXT.get() {
        // SAFETY: the map is the live second argument. Ending every physical
        // range here also covers maps returned whole and individual slab frees.
        unsafe {
            c.chunks((*regs).rdx as *const u8, finals::released);
        }
    }
}

/// # Safety
/// The image remains mapped throughout execution and no title code has run.
pub(super) unsafe fn install(image: &LoadedImage, hash: &str) -> Result<()> {
    let path =
        victory_core::env::var_os("VICTORY_HOOK_DATA").context("no local hook file configured")?;
    let data: Data =
        toml::from_str(&std::fs::read_to_string(path).context("cannot read local hook file")?)
            .map_err(|_| anyhow::anyhow!("invalid local hook file"))?;
    ensure!(data.blake3.eq_ignore_ascii_case(hash), "image hash differs");
    let layout = &data.layout;
    ensure!(
        layout.stride <= 4096
            && layout
                .address
                .checked_add(8)
                .is_some_and(|n| n <= layout.stride)
            && layout
                .length
                .checked_add(8)
                .is_some_and(|n| n <= layout.stride)
            && layout.records <= 4096
            && layout.virtual_count < layout.records
            && layout.physical_count < layout.records,
        "invalid map layout"
    );
    let address = |rva: usize, len: usize, flags: u32| -> Result<usize> {
        let end = rva.checked_add(len).context("invalid RVA")?;
        ensure!(
            end <= image.info().size_of_image as usize
                && image
                    .info()
                    .sections
                    .iter()
                    .any(|s| s.characteristics & flags == flags
                        && s.characteristics & 0x0200_0000 == 0
                        && rva >= s.rva as usize
                        && end <= s.rva as usize + s.virtual_size as usize),
            "hook data outside mapped section"
        );
        Ok(image.base() + rva)
    };
    let mut windows = [0; 3];
    for (dst, rva) in windows.iter_mut().zip(data.windows) {
        *dst = address(rva, 8, 0x4000_0000)?;
        ensure!(*dst % 8 == 0, "unaligned window global");
    }
    let mut entries = Vec::new();
    for (site, before) in [
        (&data.release, released as callhook::Before),
        (&data.release_map, map_released),
        (&data.place, placed),
    ] {
        entries.push(EntryHook {
            address: address(site.rva, site.bytes.len(), 0x6000_0000)?,
            expected: &site.bytes,
            displacement: site.displacement,
            before,
        });
    }
    ensure!(CONTEXT.get().is_none(), "hooks already configured");
    // SAFETY: trusted local instruction boundaries, matched original hash and
    // validated section bounds. All entry bytes are checked before any edit.
    unsafe {
        callhook::hook_entries(&entries)?;
    }
    CONTEXT
        .set(ContextData {
            windows,
            layout: data.layout,
        })
        .ok()
        .expect("single startup thread");
    finals::enable();
    Ok(())
}
