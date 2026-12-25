#![cfg(windows)]
//! The crash report of a stop the title makes on purpose says so (`winmac_loader::name_stop`).

use std::path::PathBuf;
use std::process::Command;

use windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION;
use windows_sys::Win32::System::Diagnostics::Debug::{
    EXCEPTION_EXECUTE_HANDLER, EXCEPTION_POINTERS, RaiseException, SetUnhandledExceptionFilter,
};

const LOG: &str = "WINMAC_TEST_STOP_LOG";
const CASE: &str = "WINMAC_TEST_STOP_CASE";
const SAYS: &str = "stopped on purpose by its check";

/// An access violation as a write (1) or read (0) of `address` makes it.
#[inline(never)]
fn fault(kind: usize, address: usize) {
    // SAFETY: the two parameters outlive the call.
    unsafe { RaiseException(EXCEPTION_ACCESS_VIOLATION as u32, 0, 2, [kind, address].as_ptr()) };
}

/// Stands for the title's check, which calls the code that faults.
#[inline(never)]
fn check(kind: usize, address: usize) {
    fault(kind, address);
    std::hint::black_box(());
}

/// Any other code of the title.
#[inline(never)]
fn elsewhere(kind: usize, address: usize) {
    fault(kind, address);
    std::hint::black_box(kind);
}

unsafe extern "system" fn unhandled(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid exception pointers.
    unsafe { winmac_loader::report_unhandled(info) };
    EXCEPTION_EXECUTE_HANDLER
}

#[test]
fn only_the_checks_own_write_is_named() {
    if let Some(log) = std::env::var_os(LOG) {
        winmac_loader::log_crashes_to(PathBuf::from(log));
        winmac_loader::name_stop(vec![check as *const () as usize], SAYS);
        // SAFETY: the filter needs no extra data.
        unsafe { SetUnhandledExceptionFilter(Some(unhandled)) };
        match std::env::var(CASE).as_deref() {
            Ok("check") => check(1, 0),
            Ok("read") => check(0, 0),
            Ok("address") => check(1, 0x10),
            _ => elsewhere(1, 0),
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (case, named) in [("check", true), ("read", false), ("address", false), ("elsewhere", false)] {
        let log = dir.path().join(format!("{case}.log"));
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "only_the_checks_own_write_is_named", "--nocapture"])
            .env(LOG, &log)
            .env(CASE, case)
            .output()
            .unwrap();
        let report = std::fs::read_to_string(&log).unwrap();
        assert!(report.contains("unhandled exception 0xc0000005 at ") && report.contains("  #1 "), "{case}: {report}");
        assert_eq!(report.contains(SAYS), named, "{case}: {report}");
    }
}
