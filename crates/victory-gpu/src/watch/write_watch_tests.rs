use super::{BLOCK, guard, title_memory_unmapping};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
};

const CHILD: &str = "VICTORY_WRITE_WATCH_TEST_CHILD";

#[test]
fn logs_writes_from_the_faulting_thread_and_other_threads() {
    if std::env::var_os(CHILD).is_some() {
        exercise_watch();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "watch::write_watch_tests::logs_writes_from_the_faulting_thread_and_other_threads",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("VICTORY_WRITE_WATCH", "1")
        .env_remove("VICTORY_WRITE_WATCH_REARM")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}\n{stderr}", output.status);
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("write watch #"))
            .count(),
        3,
        "{stderr}"
    );
}

fn exercise_watch() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("crash.log");
    victory_loader::log_crashes_to(log.clone());
    // SAFETY: create and map a private pagefile section for this test.
    let view = unsafe {
        let section = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            BLOCK as u32,
            std::ptr::null(),
        );
        assert!(!section.is_null());
        let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, BLOCK);
        CloseHandle(section);
        view
    };
    assert!(!view.Value.is_null());
    let start = view.Value as usize;
    let address = start + 0xffe8;
    let write = move |value| {
        // SAFETY: the aligned word lies in the live view. The test orders the writers.
        unsafe { (address as *mut u64).write_volatile(value) };
    };
    let (go, wait) = std::sync::mpsc::channel();
    let existing = std::thread::spawn(move || {
        wait.recv().unwrap();
        write(2);
    });
    assert!(guard(start, start + BLOCK).is_some());
    write(1);
    go.send(()).unwrap();
    existing.join().unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        write(3);
    })
    .join()
    .unwrap();
    let text = std::fs::read_to_string(log).unwrap();
    for (index, line) in text.lines().enumerate() {
        assert!(
            line.starts_with(&format!("write watch #{} ", index + 1)),
            "{line}"
        );
        assert!(
            line.contains(&format!(
                " {index:02x}00000000000000 -> {:02x}00000000000000 ",
                index + 1
            )),
            "{line}"
        );
    }
    assert_eq!(text.lines().count(), 3, "{text}");
    title_memory_unmapping(start, BLOCK);
    // SAFETY: the test's view, no longer used by any writer.
    unsafe { UnmapViewOfFile(view) };
}
