//! An opt-in x64 hardware watch on the first word of a title record.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_SINGLE_STEP,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, EXCEPTION_CONTINUE_EXECUTION,
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, GetThreadContext, ReadProcessMemory,
    SetThreadContext,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetCurrentThreadStackLimits,
    GetProcessIdOfThread, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

use crate::crash::{Aligned16, locate, log_write_watch, unwind_limited};

const BLOCK_MASK: usize = 0xffff;
const RECORD_OFFSET: usize = 0xffe8;
const SLOT0_MASK: u64 = 0xf_0003;
const SLOT0_WRITE8: u64 = (0b10 << 18) | (0b01 << 16) | 1;
const OTHER_DEBUG_CAUSES: u64 = 0xe00e; // BD, BS, BT, B1–B3
// A processor exception gives the TLS callback a live context. The running
// caller cannot use Get/SetThreadContext to read or update it.
std::arch::global_asm!(
    ".text",
    ".globl victory_write_watch_attach",
    "victory_write_watch_attach:",
    "ud2",
    "ret",
);

unsafe extern "system" {
    fn victory_write_watch_attach();
}

static REFRESH: OnceLock<Sender<u32>> = OnceLock::new();

const PRINT_LIMIT: u64 = 200;
const HISTORY: usize = 10;
const FRAMES: usize = 6;

static WATCHED: AtomicUsize = AtomicUsize::new(0);
static REARM: AtomicBool = AtomicBool::new(false);
// Only one fault may enumerate and program threads at a time. Other
// faulting threads never wait for it and can be included in its snapshot.
static ARMING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct Hit {
    number: u64,
    millis: u128,
    thread: u32,
    address: usize,
    old: Option<u64>,
    new: Option<u64>,
    stack: [usize; FRAMES],
}

static HITS: Mutex<Hits> = Mutex::new(Hits {
    total: 0,
    last_value: None,
    recent: [None; HISTORY],
});

struct Hits {
    total: u64,
    last_value: Option<u64>,
    recent: [Option<Hit>; HISTORY],
}

fn matches_offset(address: usize) -> bool {
    address & BLOCK_MASK == RECORD_OFFSET
}

fn write_dr7(dr7: u64) -> u64 {
    (dr7 & !SLOT0_MASK) | SLOT0_WRITE8
}

fn program(context: &mut CONTEXT, address: usize) {
    context.ContextFlags |= CONTEXT_DEBUG_REGISTERS_AMD64;
    context.Dr0 = (address & !7) as u64;
    context.Dr6 &= !1;
    context.Dr7 = write_dr7(context.Dr7);
}

/// Reads the configuration once, when the GPU installs its guard handler.
pub fn enabled() -> bool {
    if victory_core::env::var_os("VICTORY_WRITE_WATCH").is_some_and(|value| value == "1") {
        crate::threads::keep_callback();
        REARM.store(
            victory_core::env::var_os("VICTORY_WRITE_WATCH_REARM").is_some_and(|value| value == "1"),
            Ordering::Relaxed,
        );
        true
    } else {
        false
    }
}

/// Let the CPU retry a guarded store on the watched block (including the
/// triggering store). The title-store fast path can write via an alias.
pub fn retry_store(address: usize) -> bool {
    let watched = WATCHED.load(Ordering::Acquire);
    (watched != 0 && (address ^ watched) & !BLOCK_MASK == 0)
        || (matches_offset(address) && (watched == 0 || REARM.load(Ordering::Relaxed)))
}

/// Arms on a handled write fault that will retry the faulting instruction.
///
/// # Safety
/// `info` is the live exception. Call after dropping the GPU handler's guards.
pub unsafe fn arm_after_write_fault(info: *mut EXCEPTION_POINTERS) {
    // SAFETY: the caller supplies the live exception and context.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    if record.ExceptionCode != EXCEPTION_ACCESS_VIOLATION
        || record.NumberParameters < 2
        || record.ExceptionInformation[0] != 1
        || context.Rip != record.ExceptionAddress as u64
    {
        return;
    }
    let address = record.ExceptionInformation[1];
    if !matches_offset(address) {
        return;
    }
    let rearm = REARM.load(Ordering::Relaxed);
    if (WATCHED.load(Ordering::Acquire) != 0 && !rearm) || ARMING.swap(true, Ordering::AcqRel) {
        return;
    }

    if WATCHED.load(Ordering::Relaxed) == 0 || rearm {
        start_refresh_thread();
        {
            let mut hits = HITS.lock().unwrap_or_else(|e| e.into_inner());
            hits.last_value = read_value(address);
            WATCHED.store(address, Ordering::Release);
        }
        // The address is published before taking the snapshot so any thread
        // the snapshot misses can pick it up from its attach callback.
        for id in crate::threads::other_threads() {
            arm_thread(id, address);
        }
        program(context, address);
    }
    ARMING.store(false, Ordering::Release);
}

fn arm_thread(id: u32, address: usize) {
    // SAFETY: a plain query of the calling process.
    let process = unsafe { GetCurrentProcessId() };
    let mut context = Aligned16(CONTEXT {
        ContextFlags: CONTEXT_DEBUG_REGISTERS_AMD64,
        // SAFETY: zeroed is a valid CONTEXT.
        ..unsafe { std::mem::zeroed() }
    });
    // SAFETY: callers exclude their own thread. Verify ownership after
    // opening in case the thread exited and its id was reused.
    unsafe {
        let thread = OpenThread(
            THREAD_GET_CONTEXT
                | THREAD_SET_CONTEXT
                | THREAD_SUSPEND_RESUME
                | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            id,
        );
        if thread.is_null() {
            return;
        }
        if GetProcessIdOfThread(thread) == process && SuspendThread(thread) != u32::MAX {
            // The suspended thread may hold a runtime or loader lock.
            // Do only register operations until it is resumed.
            if GetThreadContext(thread, &mut context.0) != 0 {
                program(&mut context.0, address);
                SetThreadContext(thread, &context.0);
            }
            ResumeThread(thread);
        }
        CloseHandle(thread);
    }
}

fn start_refresh_thread() {
    if REFRESH.get().is_some() {
        return;
    }
    let (send, receive) = mpsc::channel();
    let started = std::thread::Builder::new().spawn(move || {
        // SAFETY: a plain query of the calling thread.
        let me = unsafe { GetCurrentThreadId() };
        while let Ok(id) = receive.recv() {
            // Windows can restore the original startup context after TLS.
            // Give startup a chance to finish before refreshing the slot.
            std::thread::sleep(Duration::from_millis(2));
            for id in std::iter::once(id)
                .chain(receive.try_iter())
                .filter(|&id| id != me)
            {
                loop {
                    let address = WATCHED.load(Ordering::Acquire);
                    arm_thread(id, address);
                    if address == WATCHED.load(Ordering::Acquire) {
                        break;
                    }
                }
            }
        }
    });
    if started.is_ok() {
        let _ = REFRESH.set(send);
    }
}

/// Queues a refresh when the loader's thread callback finishes.
pub(crate) struct ThreadAttach;

impl Drop for ThreadAttach {
    fn drop(&mut self) {
        if let Some(send) = REFRESH.get() {
            // SAFETY: a plain query of the calling thread.
            let _ = send.send(unsafe { GetCurrentThreadId() });
        }
    }
}

pub(crate) fn thread_attach() -> Option<ThreadAttach> {
    let mut address = WATCHED.load(Ordering::Acquire);
    if address == 0 {
        return None;
    }
    loop {
        // SAFETY: the watch handler was installed before the address was
        // published and resumes at the instruction after `ud2`.
        unsafe { victory_write_watch_attach() };
        let current = WATCHED.load(Ordering::Acquire);
        if current == address {
            break;
        }
        address = current;
    }
    Some(ThreadAttach)
}

/// Consumes our attach exception and slot-0 traps. Other exceptions go on
/// to the normal GPU handler.
///
/// # Safety
/// `info` is the live exception and context provided to the handler.
pub unsafe fn exception(info: *mut EXCEPTION_POINTERS) -> Option<i32> {
    // SAFETY: the caller supplies the live exception and context.
    let record = unsafe { &*(*info).ExceptionRecord };
    let code = record.ExceptionCode;
    let attach = code == EXCEPTION_ILLEGAL_INSTRUCTION
        && record.ExceptionAddress as usize == victory_write_watch_attach as *const () as usize;
    if !attach && code != EXCEPTION_SINGLE_STEP {
        return None;
    }
    let address = WATCHED.load(Ordering::Acquire);
    if address == 0 {
        return None;
    }
    // SAFETY: as above.
    let context = unsafe { &mut *(*info).ContextRecord };
    if attach {
        program(context, address);
        context.Rip += 2; // past `ud2`, to `ret`
        return Some(EXCEPTION_CONTINUE_EXECUTION);
    }
    if context.Dr6 & 1 == 0
        || context.Dr7 & SLOT0_MASK != SLOT0_WRITE8
        || !matches_offset(context.Dr0 as usize)
    {
        return Some(EXCEPTION_CONTINUE_SEARCH);
    }

    context.Dr6 &= !1;
    if context.Dr0 as usize == address {
        record_hit(address, *context);
    } else {
        // A trap from the preceding watch can already be in flight on a
        // thread when a different address is armed. Refresh its context.
        program(context, address);
    }
    Some(if context.Dr6 & OTHER_DEBUG_CAUSES == 0 {
        EXCEPTION_CONTINUE_EXECUTION
    } else {
        EXCEPTION_CONTINUE_SEARCH
    })
}

fn read_value(address: usize) -> Option<u64> {
    let mut bytes = [0u8; 8];
    // SAFETY: the kernel probes the watched address, which may have become
    // unreadable. The destination is a live eight-byte buffer.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then(|| u64::from_le_bytes(bytes))
}

fn record_hit(address: usize, context: CONTEXT) {
    let mut hit = {
        let mut hits = HITS.lock().unwrap_or_else(|e| e.into_inner());
        if WATCHED.load(Ordering::Relaxed) != address {
            return;
        }
        let new = read_value(address);
        let old = std::mem::replace(&mut hits.last_value, new);
        hits.total += 1;
        let mut stack = [0; FRAMES];
        stack[0] = context.Rip as usize;
        let hit = Hit {
            number: hits.total,
            millis: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            // SAFETY: a plain query of the calling thread.
            thread: unsafe { GetCurrentThreadId() },
            address,
            old,
            new,
            stack,
        };
        hits.recent[hit.slot()] = Some(hit);
        hit
    };

    let (mut low, mut high) = (0, 0);
    // SAFETY: writes the current thread's stack bounds.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    let mut frames = Vec::with_capacity(FRAMES);
    unwind_limited(context, low, high, &mut frames, FRAMES);
    for (slot, pc) in hit.stack.iter_mut().zip(frames) {
        *slot = pc as usize;
    }
    {
        let mut hits = HITS.lock().unwrap_or_else(|e| e.into_inner());
        let slot = &mut hits.recent[hit.slot()];
        if slot.is_some_and(|entry| entry.number == hit.number) {
            *slot = Some(hit);
        }
    }
    if hit.number <= PRINT_LIMIT {
        log_write_watch(&(hit.line(locate) + "\n"));
    }
}

impl Hit {
    fn slot(&self) -> usize {
        (self.number - 1) as usize % HISTORY
    }

    fn line(&self, locate: impl Fn(usize) -> String) -> String {
        fn bytes(value: Option<u64>) -> String {
            let Some(value) = value else {
                return "unreadable".to_owned();
            };
            let mut text = String::with_capacity(16);
            for byte in value.to_le_bytes() {
                use std::fmt::Write as _;
                let _ = write!(text, "{byte:02x}");
            }
            text
        }
        let mut stack = self
            .stack
            .into_iter()
            .take_while(|&pc| pc != 0)
            .map(&locate);
        let rip = stack.next().unwrap_or_else(|| locate(0));
        let stack = stack.collect::<Vec<_>>().join(" <- ");
        format!(
            "write watch #{} unix-ms={} tid={} rip={} addr={:#x} {} -> {} stack=[{}]",
            self.number,
            self.millis,
            self.thread,
            rip,
            self.address,
            bytes(self.old),
            bytes(self.new),
            stack
        )
    }
}

pub(crate) fn report(fault: usize, line: &mut impl FnMut(String)) {
    let watched = WATCHED.load(Ordering::Acquire);
    if watched == 0 {
        return;
    }
    let hits = HITS.try_lock().ok().map(|hits| (hits.total, hits.recent));
    let watched = WATCHED.load(Ordering::Acquire);
    line(format!(
        "  write watch {watched:#x}, fault address {fault:#x}, within 32 bytes: {}",
        watched.abs_diff(fault) <= 32
    ));
    let Some((total, recent)) = hits else {
        line("  write watch history busy".to_owned());
        return;
    };
    line(format!(
        "  write watch hits {total}, last {}:",
        total.min(HISTORY as u64)
    ));
    let mut recent: Vec<_> = recent.into_iter().flatten().collect();
    recent.sort_unstable_by_key(|hit| hit.number);
    for hit in recent {
        line(format!("  {}", hit.line(locate)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dr7_enables_only_local_write8_in_slot_0() {
        let dr7 = write_dr7(u64::MAX);
        assert_eq!(dr7 & 0b11, 0b01);
        assert_eq!((dr7 >> 16) & 0b11, 0b01);
        assert_eq!((dr7 >> 18) & 0b11, 0b10);
        assert_eq!(dr7 & !SLOT0_MASK, u64::MAX & !SLOT0_MASK);
    }

    #[test]
    fn matches_only_the_first_byte_of_the_record() {
        assert!(matches_offset(0x0000_0008_1234_ffe8));
        assert!(matches_offset(0xffe8));
        for address in [0, 0xffe7, 0xffe9, 0xfff0, 0x1_0000] {
            assert!(!matches_offset(address));
        }
    }

    #[test]
    fn line_includes_the_post_write_pc_and_bytes_in_memory_order() {
        let hit = Hit {
            number: 7,
            millis: 1234,
            thread: 56,
            address: 0x2_ffe8,
            old: Some(0x0807_0605_0403_0201),
            new: Some(0),
            stack: [0x1020, 0x1030, 0, 0, 0, 0],
        };
        assert_eq!(
            hit.line(|pc| format!("title+{:#x}", pc - 0x1000)),
            "write watch #7 unix-ms=1234 tid=56 rip=title+0x20 addr=0x2ffe8 0102030405060708 -> 0000000000000000 stack=[title+0x30]"
        );
        assert!(
            Hit { new: None, ..hit }
                .line(|pc| format!("{pc:#x}"))
                .contains("-> unreadable")
        );
    }
}
