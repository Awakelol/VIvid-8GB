//! First-fault replacements for wait hints and a cache-line clearing loop.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, FlushInstructionCache};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub(crate) const STUBS_LEN: usize = 64 << 10;

pub(crate) fn jump(at: usize, to: usize) -> Option<[u8; 5]> {
    let displacement = i32::try_from(to as i128 - at.checked_add(5)? as i128).ok()?;
    let mut code = [0xe9; 5];
    code[1..].copy_from_slice(&displacement.to_le_bytes());
    Some(code)
}

pub(crate) fn near(at: usize) -> Option<usize> {
    at.checked_add(5)?;
    let base = at & !(STUBS_LEN - 1);
    let mut candidates = (0..=(1 << 31) / STUBS_LEN).flat_map(|step| {
        let delta = step * STUBS_LEN;
        [
            base.checked_add(delta),
            base.checked_sub(delta).filter(|_| step != 0),
        ]
        .into_iter()
        .flatten()
    });
    candidates.find_map(|addr| reserve_near(at, addr))
}

fn reserve_near(at: usize, addr: usize) -> Option<usize> {
    if addr == 0 {
        return None;
    }
    jump(at, addr)?;
    jump(at, addr.checked_add(STUBS_LEN - 1)?)?;
    // A fixed-address reservation fails if any of it is occupied.
    let block = unsafe {
        VirtualAlloc(
            addr as _,
            STUBS_LEN,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_EXECUTE_READWRITE,
        )
    };
    (!block.is_null()).then_some(block as usize)
}

const MONITOR: [u8; 3] = [0x0f, 0x01, 0xfa];
const WAIT: [u8; 3] = [0x0f, 0x01, 0xfb];
const ZERO: [u8; 3] = [0x0f, 0x01, 0xfc];
const SLOT: usize = 256;

/// Replace just the decoded bytes with one aligned CAS. The mutex in the caller
/// also serializes protection changes to sites that share a page.
unsafe fn replace(at: usize, expected: &[u8], replacement: &[u8]) -> bool {
    let offset = at & 7;
    if expected.len() != replacement.len() || offset + expected.len() > 8 {
        return false;
    }
    let base = (at & !7) as *mut u64;
    unsafe {
        let mut protection = 0;
        if VirtualProtect(base.cast(), 8, PAGE_EXECUTE_READWRITE, &mut protection) == 0 {
            return false;
        }
        let exchange = |from: &[u8], to: &[u8]| {
            // Construct the atomic reference only while the word is writable.
            let word = AtomicU64::from_ptr(base);
            let old = word.load(Ordering::Acquire);
            let mut bytes = old.to_le_bytes();
            let field = &mut bytes[offset..offset + from.len()];
            if field != from {
                return false;
            }
            field.copy_from_slice(to);
            word.compare_exchange(
                old,
                u64::from_le_bytes(bytes),
                Ordering::SeqCst,
                Ordering::Relaxed,
            )
            .is_ok()
        };
        let written = exchange(expected, replacement);
        let mut previous = 0;
        let restored = VirtualProtect(base.cast(), 8, protection, &mut previous) != 0;
        if !written {
            if !restored {
                VirtualProtect(base.cast(), 8, protection, &mut previous);
            }
            return false;
        }
        if restored && FlushInstructionCache(GetCurrentProcess(), at as _, expected.len()) != 0 {
            return true;
        }
        // A published stub stays alive even if a later OS call fails. Undo the
        // edit while the page is writable so the fallback can read the original.
        if !restored || VirtualProtect(base.cast(), 8, PAGE_EXECUTE_READWRITE, &mut previous) != 0 {
            exchange(replacement, expected);
            VirtualProtect(base.cast(), 8, protection, &mut previous);
            FlushInstructionCache(GetCurrentProcess(), at as _, expected.len());
        }
    }
    false
}

/// An aligned loop and an unaligned loop. Both finish with the title's CMP
/// and leave the guest stack, SIMD registers and all GPRs except RAX alone.
fn loop_stub(stub: usize, resume: usize, cmp: &[u8]) -> Option<Vec<u8>> {
    let mut code = vec![0xa8, 63, 0x75, 0]; // test al,63 / jnz unaligned
    for aligned in [true, false] {
        let top = code.len();
        if aligned {
            for disp in (0..64).step_by(8) {
                code.extend([0x48, 0xc7, 0x40, disp, 0, 0, 0, 0]); // mov qword [rax+disp],0
            }
        } else {
            code[3] = u8::try_from(top - 4).ok()?;
            // Rotate the byte index into the high three bits. [rax*8] now
            // addresses the containing qword, discarding those bits. Toggle
            // the qword index to visit all eight words and return to the first.
            code.extend([0x48, 0xc1, 0xc8, 3]); // ror rax,3
            for toggle in [1, 2, 1, 4, 1, 2, 1, 4] {
                code.extend([0x48, 0xc7, 0x04, 0xc5, 0, 0, 0, 0, 0, 0, 0, 0]);
                code.extend([0x34, toggle]); // xor al,toggle
            }
            code.extend([0x48, 0xc1, 0xc0, 3]); // rol rax,3
        }
        code.extend([0x48, 0x83, 0xc0, 0x40]); // add rax,64
        code.extend(cmp);
        code.extend([0x0f, 0x82]); // jb top
        code.extend(
            i32::try_from(top as isize - (code.len() + 4) as isize)
                .ok()?
                .to_le_bytes(),
        );
        code.extend(jump(stub + code.len(), resume)?);
    }
    Some(code)
}

#[derive(Default)]
struct Patches {
    // A thread can enter the handler after a peer patched its faulting RIP.
    // Keep both successes and refusals. A fallback reading a declined site
    // can then finish without a later patch racing its instruction reads.
    sites: BTreeMap<usize, Option<Installed>>,
    // First unused byte in each process-lifetime allocation.
    rooms: BTreeMap<usize, usize>,
}

enum Installed {
    Wait([u8; 3]),
    Loop { entry: [u8; 5], stub: usize },
}

impl Installed {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Wait(bytes) => bytes,
            Self::Loop { entry, .. } => entry,
        }
    }

    fn resume(&self, ctx: &mut CONTEXT) {
        if let Self::Loop { stub, .. } = self {
            ctx.Rip = *stub as u64;
        }
    }
}

impl Patches {
    /// Keep the first two bytes of ADD at offset three. Even a thread which
    /// branched directly into the loop body can still execute the original ADD.
    /// The low 16 displacement bits give us a 64 KiB window for the stub entry.
    fn slot(&mut self, at: usize) -> Option<usize> {
        let first = (at + 5).checked_add_signed(0x8348_0000u32 as i32 as isize)?;
        let last = first + 0xffff;
        for base in [last & !(STUBS_LEN - 1), first & !(STUBS_LEN - 1)] {
            let next = self.rooms.get(&base).copied();
            let stub = next.unwrap_or(base).max(first);
            if stub <= last
                && stub + SLOT <= base + STUBS_LEN
                && (next.is_some() || reserve_near(at, base).is_some())
            {
                self.rooms.insert(base, stub + SLOT);
                return Some(stub);
            }
        }
        None
    }

    unsafe fn install_loop(&mut self, at: usize, original: &[u8]) -> Option<Installed> {
        let stub = self.slot(at)?;
        let entry = jump(at, stub)?;
        let body = loop_stub(stub, at + 12, &original[7..10])?;
        if body.len() > SLOT || entry[3..] != original[3..5] {
            return None;
        }
        unsafe {
            (stub as *mut u8).copy_from_nonoverlapping(body.as_ptr(), body.len());
            if FlushInstructionCache(GetCurrentProcess(), stub as _, body.len()) == 0 {
                return None;
            }
            // Only the first three bytes differ. The same CAS as a wait patch
            // publishes a five-byte jump without ever modifying the loop body.
            if (at as *const [u8; 12]).read() != original
                || !replace(at, &original[..3], &entry[..3])
            {
                return None;
            }
        }
        Some(Installed::Loop { entry, stub })
    }

    unsafe fn handle(&mut self, ctx: &mut CONTEXT, waits: bool, zero: bool) -> (i32, bool) {
        let at = ctx.Rip as usize;
        if let Some(installed) = self.sites.get(&at) {
            let Some(patch) = installed else {
                return (0, false);
            };
            let bytes = patch.bytes();
            // Only restart a stale fault for our own live replacement.
            if unsafe { std::slice::from_raw_parts(at as *const u8, bytes.len()) } == bytes {
                patch.resume(ctx);
                return (-1, false);
            }
            self.sites.remove(&at);
        }
        let room = 4096 - (at & 4095);
        if room < 3 || (at & 7) + 3 > 8 {
            return (0, false);
        }
        let prefix = unsafe { (at as *const [u8; 3]).read() };
        let installed = match prefix {
            MONITOR | WAIT if waits => {
                let bytes = if prefix == MONITOR {
                    [0x0f, 0x1f, 0]
                } else {
                    [0xf3, 0x90, 0x90]
                };
                unsafe { replace(at, &prefix, &bytes) }.then_some(Installed::Wait(bytes))
            }
            ZERO if zero && room >= 12 => {
                let original = unsafe { (at as *const [u8; 12]).read() };
                if crate::crash::clzero_limit(&original[3..]).is_none() {
                    return (0, false);
                }
                unsafe { self.install_loop(at, &original) }
            }
            _ => return (0, false),
        };
        let handled = installed.is_some();
        if let Some(patch) = &installed {
            patch.resume(ctx);
        }
        self.sites.insert(at, installed);
        (if handled { -1 } else { 0 }, handled)
    }
}

/// Called for an illegal instruction with its saved register state and a readable code page.
pub(crate) unsafe fn emulate(ctx: &mut CONTEXT) -> i32 {
    static PATCHES: LazyLock<Mutex<Patches>> = LazyLock::new(|| Mutex::new(Patches::default()));
    static SETTINGS: LazyLock<(bool, bool)> = LazyLock::new(|| {
        let enabled = |key| victory_core::env::var_os(key).is_none_or(|v| v != "0");
        (
            enabled("VICTORY_PATCH_WAITS"),
            enabled("VICTORY_PATCH_CLZERO"),
        )
    });
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let (waits, zero) = *SETTINGS;
    if !waits && !zero {
        return 0;
    }
    let (result, installed) = unsafe {
        PATCHES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .handle(ctx, waits, zero)
    };
    if installed && !LOGGED.swap(true, Ordering::Relaxed) {
        tracing::info!(waits, zero, "Patched a faulting console instruction");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, PAGE_EXECUTE_READ, VirtualFree};

    struct Code(usize);

    impl Code {
        fn new() -> Self {
            let base = unsafe {
                VirtualAlloc(
                    std::ptr::null(),
                    STUBS_LEN,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_EXECUTE_READWRITE,
                )
            } as usize;
            assert_ne!(base, 0);
            Self(base)
        }

        fn write(&self, at: usize, bytes: &[u8]) {
            assert!(at >= self.0 && at + bytes.len() <= self.0 + STUBS_LEN);
            unsafe {
                (at as *mut u8).copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                assert_ne!(
                    FlushInstructionCache(GetCurrentProcess(), at as _, bytes.len()),
                    0
                );
            }
        }
    }

    impl Drop for Code {
        fn drop(&mut self) {
            unsafe {
                VirtualFree(self.0 as _, 0, MEM_RELEASE);
            }
        }
    }

    #[test]
    fn rel32_boundaries_and_near_allocations() {
        let at = 1usize << 34;
        for distance in [i32::MIN, -5, 0, i32::MAX] {
            let target = (at + 5).wrapping_add_signed(distance as isize);
            let code = jump(at, target).unwrap();
            assert_eq!(code[0], 0xe9);
            assert_eq!(code[1..], distance.to_le_bytes());
        }
        assert!(jump(at, at + 5 + (1 << 31)).is_none());
        assert!(jump(at, at + 4 - (1 << 31)).is_none());
        assert!(near(usize::MAX).is_none());
        let code = Code::new();
        let block = Code(near(code.0).unwrap());
        assert_eq!(block.0 % STUBS_LEN, 0);
        assert!(jump(code.0, block.0 + STUBS_LEN - 1).is_some());
        assert!(jump(code.0, block.0).is_some());
    }

    #[test]
    fn wait_sites_preserve_neighbors_and_restart_late_faults() {
        let page = Code::new();
        for (offset, original, expected) in [
            (3, MONITOR, [0x0f, 0x1f, 0]),
            (13, WAIT, [0xf3, 0x90, 0x90]),
        ] {
            page.write(page.0, &[0xcc; 32]);
            let at = page.0 + offset;
            page.write(at, &original);
            let mut old = 0;
            unsafe {
                assert_ne!(
                    VirtualProtect(page.0 as _, 4096, PAGE_EXECUTE_READ, &mut old),
                    0
                );
                let mut state = Patches::default();
                let mut ctx: CONTEXT = std::mem::zeroed();
                ctx.Rip = at as u64;
                assert_eq!(state.handle(&mut ctx, false, true), (0, false));
                assert_eq!(state.handle(&mut ctx, true, false), (-1, true));
                assert_eq!(ctx.Rip, at as u64);
                assert_eq!(state.handle(&mut ctx, true, false), (-1, false));
                let mut surrounding = [0xcc; 32];
                surrounding[offset..offset + 3].copy_from_slice(&expected);
                assert_eq!((page.0 as *const [u8; 32]).read(), surrounding);
                assert!(!replace(at, &original, &expected));
                assert_ne!(
                    VirtualProtect(page.0 as _, 4096, PAGE_EXECUTE_READWRITE, &mut old),
                    0
                );
                assert_eq!(old, PAGE_EXECUTE_READ);
            }
        }
        for offset in [6, 7, 4094, 4095] {
            let at = page.0 + offset;
            page.write(at, &MONITOR);
            unsafe {
                let mut ctx: CONTEXT = std::mem::zeroed();
                ctx.Rip = at as u64;
                assert_eq!(Patches::default().handle(&mut ctx, true, true), (0, false));
                assert_eq!((at as *const [u8; 3]).read(), MONITOR);
            }
        }
    }

    fn original_loop(reg: u8, opcode: u8) -> [u8; 12] {
        let cmp = if opcode == 0x39 {
            [0x48 | (reg >> 3) << 2, opcode, 0xc0 | (reg & 7) << 3]
        } else {
            [0x48 | reg >> 3, opcode, 0xc0 | reg & 7]
        };
        let mut code = [0x0f, 1, 0xfc, 0x48, 0x83, 0xc0, 64, 0, 0, 0, 0x72, 0xf4];
        code[7..10].copy_from_slice(&cmp);
        code
    }

    // Emit a RIP-relative load or store between the test's state and a GPR.
    fn transfer(code: &mut Vec<u8>, base: usize, reg: u8, op: u8, address: usize) {
        code.extend([0x48 | (reg >> 3) << 2, op, 5 | (reg & 7) << 3]);
        code.extend(((address as isize - (base + code.len() + 4) as isize) as i32).to_le_bytes());
    }

    // Save the host's nonvolatile registers and stack. No stack access while
    // the test's RSP is live, including when it is also the loop limit.
    fn harness(page: &Code, at: usize, registers: &[u64; 16]) -> usize {
        let saved_sp = page.0 + 0x1800;
        let results = saved_sp + 8;
        let mut enter = vec![
            0x53, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57,
        ];
        transfer(&mut enter, page.0, 4, 0x89, saved_sp);
        enter.extend([0x31, 0xc0]); // known initial flags
        for (reg, value) in registers.iter().enumerate() {
            enter.extend([0x48 | (reg as u8 >> 3), 0xb8 | reg as u8 & 7]);
            enter.extend(value.to_le_bytes());
        }
        enter.extend(jump(page.0 + enter.len(), at).unwrap());
        page.write(page.0, &enter);
        let mut leave = Vec::new();
        for reg in 0..16 {
            transfer(&mut leave, at + 12, reg, 0x89, results + reg as usize * 8);
        }
        transfer(&mut leave, at + 12, 4, 0x8b, saved_sp);
        leave.extend([0x9c, 0x58]); // pushfq / pop rax
        transfer(&mut leave, at + 12, 0, 0x89, results + 128);
        leave.extend([
            0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5f, 0x5e, 0x5d, 0x5b, 0xc3,
        ]);
        page.write(at + 12, &leave);
        results
    }

    #[test]
    fn native_clzero_matches_generated_loops() {
        use std::arch::x86_64::__cpuid;
        if __cpuid(0x8000_0000).eax < 0x8000_0008 || __cpuid(0x8000_0008).ebx & 1 == 0 {
            eprintln!("Skipping the native CLZERO comparison on this CPU");
            return;
        }
        #[repr(align(64))]
        struct Lines([u8; 320]);
        let mut lines = Lines([0; 320]);
        let page = Code::new();
        let at = page.0 + 0x805;
        let stub = page.0 + 0x2000;
        for reg in 1..16 {
            for op in [0x39, 0x3b] {
                let original = original_loop(reg, op);
                assert_eq!(crate::crash::clzero_limit(&original[3..]), Some(reg));
                let body = loop_stub(stub, at + 12, &original[7..10]).unwrap();
                assert!(body.len() <= 256);
                page.write(stub, &body);
                for offset in 0..64 {
                    let addr = lines.0.as_mut_ptr() as u64 + 64 + offset;
                    let mut registers = std::array::from_fn(|n| 0xdead_beef_0000_1111 + n as u64);
                    registers[0] = addr;
                    registers[4] = addr + 100;
                    registers[reg as usize] = addr + [0, 64, 100][offset as usize % 3];
                    let results = harness(&page, at, &registers);
                    let mut run = |entry: &[u8]| {
                        lines.0.fill(0xa5);
                        page.write(at, entry);
                        unsafe {
                            std::mem::transmute::<usize, extern "C" fn()>(page.0)();
                            // CLZERO may use weakly ordered stores.
                            std::arch::x86_64::_mm_mfence();
                            (lines.0, (results as *const [u64; 17]).read())
                        }
                    };
                    let native = run(&original);
                    let translated = run(&jump(at, stub).unwrap());
                    assert_eq!(native, translated, "reg {reg} op {op:x} offset {offset}");
                }
            }
        }
    }

    #[test]
    fn other_loops_and_unavailable_stub_space_fall_back() {
        let page = Code::new();
        let mut state = Patches::default();
        // No user address can give this low site an ADD-preserving displacement.
        assert!(state.slot(0x10000).is_none());
        for (index, replacement) in [
            (3, 0x49),
            (6, 32),
            (7, 0x40),
            (8, 0x38),
            (9, 0x10),
            (9, 0xc0),
            (10, 0x76),
            (11, 0xf5),
        ] {
            let mut bytes = original_loop(2, 0x39);
            bytes[index] = replacement;
            page.write(page.0, &bytes);
            unsafe {
                let mut ctx: CONTEXT = std::mem::zeroed();
                ctx.Rip = page.0 as u64;
                assert_eq!(state.handle(&mut ctx, true, true), (0, false));
                assert_eq!(ctx.Rip, page.0 as u64);
                assert_eq!((page.0 as *const [u8; 12]).read(), bytes);
            }
        }
    }

    #[test]
    fn first_loop_fault_publishes_a_jump_with_the_add_intact() {
        let page = Code::new();
        let at = page.0 + 0x805;
        let original = original_loop(15, 0x3b);
        page.write(at, &original);
        unsafe {
            let mut ctx: CONTEXT = std::mem::zeroed();
            ctx.Rip = at as u64;
            let mut state = Patches::default();
            assert_eq!(state.handle(&mut ctx, true, false), (0, false));
            assert_eq!(state.handle(&mut ctx, false, true), (-1, true));
            let stub = ctx.Rip as usize;
            assert_eq!((at as *const [u8; 5]).read(), jump(at, stub).unwrap());
            assert_eq!((at as *const [u8; 12]).read()[3..], original[3..]);
            ctx.Rip = at as u64;
            assert_eq!(state.handle(&mut ctx, false, true), (-1, false));
            assert_eq!(ctx.Rip, stub as u64);
            // This private patch can no longer be reached when the test exits.
            drop(Code(stub & !(STUBS_LEN - 1)));
        }
    }
}
