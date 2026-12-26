// SPDX-License-Identifier: GPL-3.0-or-later
//! mac: the title's events kept in the process (`WINMAC_OWN_EVENTS=1`, `winmac_gpu::title_events`; not bound without it).
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! The title's `SetEvent`, `ResetEvent` and waits for one object are answered there. Each call that needs the host's own
//! event is passed on after the event has gone back to the host for good, and a handle that is closed is forgotten.
//! What is not bound here (a wait inside another library, a file read that sets an event) the thread there notices.
#![allow(non_snake_case)]

use core::ffi::c_void;

use windows_sys::Win32::Foundation::{self as handles, DUPLICATE_CLOSE_SOURCE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading as host;
use winmac_gpu::title_events::{closing, let_go, made, reset, set, wait};

use crate::{HleModule, hle_export};

type Handle = *mut c_void;

/// Whether the title's events are to be bound here.
pub(crate) fn on() -> bool {
    winmac_gpu::title_events::on()
}

/// `SetEvent` by this layer on an event the title waits for.
pub(crate) fn signal(event: Handle) {
    if on() {
        set(event);
    } else {
        // SAFETY: the title's event handle (or ours for it), valid as the caller says.
        unsafe { host::SetEvent(event) };
    }
}

/// To be called before this layer closes an event of its own that the title waited for.
pub(crate) fn forget(event: Handle) {
    if on() {
        closing(event);
    }
}

/// A new event starts anew, whatever had its handle before.
fn new(event: Handle) -> Handle {
    // SAFETY: a plain call: the host's error (or that the name was there already) is the title's to read.
    let error = unsafe { handles::GetLastError() };
    made(event);
    // SAFETY: as above.
    unsafe { handles::SetLastError(error) };
    event
}

extern "system" fn CreateEventA(security: *const SECURITY_ATTRIBUTES, manual: i32, initial: i32, name: *const u8) -> Handle {
    // SAFETY: the title's call, passed on.
    new(unsafe { host::CreateEventA(security, manual, initial, name) })
}

extern "system" fn CreateEventW(security: *const SECURITY_ATTRIBUTES, manual: i32, initial: i32, name: *const u16) -> Handle {
    // SAFETY: the title's call, passed on.
    new(unsafe { host::CreateEventW(security, manual, initial, name) })
}

extern "system" fn CreateEventExA(security: *const SECURITY_ATTRIBUTES, name: *const u8, flags: u32, access: u32) -> Handle {
    // SAFETY: the title's call, passed on.
    new(unsafe { host::CreateEventExA(security, name, flags, access) })
}

extern "system" fn CreateEventExW(security: *const SECURITY_ATTRIBUTES, name: *const u16, flags: u32, access: u32) -> Handle {
    // SAFETY: the title's call, passed on.
    new(unsafe { host::CreateEventExW(security, name, flags, access) })
}

extern "system" fn SetEvent(event: Handle) -> i32 {
    set(event)
}

extern "system" fn ResetEvent(event: Handle) -> i32 {
    reset(event)
}

extern "system" fn WaitForSingleObject(object: Handle, ms: u32) -> u32 {
    wait(object, ms)
}

extern "system" fn WaitForSingleObjectEx(object: Handle, ms: u32, alertable: i32) -> u32 {
    if alertable == 0 {
        return wait(object, ms);
    }
    let_go(object);
    // SAFETY: the title's call, passed on.
    unsafe { host::WaitForSingleObjectEx(object, ms, alertable) }
}

/// The events among the title's `count` handles go back to the host.
fn let_go_all(count: u32, objects: *const Handle) {
    // No wait takes more than 64.
    if !objects.is_null() && count <= 64 {
        for n in 0..count as usize {
            // SAFETY: the title's array of `count` handles.
            let_go(unsafe { *objects.add(n) });
        }
    }
}

extern "system" fn WaitForMultipleObjects(count: u32, objects: *const Handle, all: i32, ms: u32) -> u32 {
    let_go_all(count, objects);
    // SAFETY: the title's call, passed on.
    unsafe { host::WaitForMultipleObjects(count, objects, all, ms) }
}

extern "system" fn WaitForMultipleObjectsEx(count: u32, objects: *const Handle, all: i32, ms: u32, alertable: i32) -> u32 {
    let_go_all(count, objects);
    // SAFETY: the title's call, passed on.
    unsafe { host::WaitForMultipleObjectsEx(count, objects, all, ms, alertable) }
}

extern "system" fn SignalObjectAndWait(signal: Handle, object: Handle, ms: u32, alertable: i32) -> u32 {
    let_go(signal);
    let_go(object);
    // SAFETY: the title's call, passed on.
    unsafe { host::SignalObjectAndWait(signal, object, ms, alertable) }
}

extern "system" fn PulseEvent(event: Handle) -> i32 {
    let_go(event);
    // SAFETY: the title's call, passed on.
    unsafe { host::PulseEvent(event) }
}

extern "system" fn RegisterWaitForSingleObject(
    out: *mut Handle,
    object: Handle,
    callback: host::WAITORTIMERCALLBACK,
    context: *const c_void,
    ms: u32,
    flags: u32,
) -> i32 {
    let_go(object);
    // SAFETY: the title's call, passed on.
    unsafe { host::RegisterWaitForSingleObject(out, object, callback, context, ms, flags) }
}

extern "system" fn SetThreadpoolWait(waits: isize, object: Handle, timeout: *const handles::FILETIME) {
    let_go(object);
    // SAFETY: the title's call, passed on.
    // SAFETY: the title's call, passed on.
    unsafe { host::SetThreadpoolWait(waits, object, timeout) }
}

extern "system" fn DuplicateHandle(
    from: Handle,
    object: Handle,
    to: Handle,
    out: *mut Handle,
    access: u32,
    inherit: i32,
    options: u32,
) -> i32 {
    let_go(object);
    if options & DUPLICATE_CLOSE_SOURCE != 0 {
        closing(object);
    }
    // SAFETY: the title's call, passed on.
    unsafe { handles::DuplicateHandle(from, object, to, out, access, inherit, options) }
}

extern "system" fn CloseHandle(object: Handle) -> i32 {
    closing(object);
    // SAFETY: the title's call, passed on.
    unsafe { handles::CloseHandle(object) }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "own_events",
        dlls: &[
            "kernel32.dll",
            "kernelbase.dll",
            "api-ms-win-core-synch-*",
            "api-ms-win-core-handle-*",
            "api-ms-win-core-threadpool-*",
        ],
        exports: vec![
            hle_export!(CreateEventA),
            hle_export!(CreateEventW),
            hle_export!(CreateEventExA),
            hle_export!(CreateEventExW),
            hle_export!(SetEvent),
            hle_export!(ResetEvent),
            hle_export!(WaitForSingleObject),
            hle_export!(WaitForSingleObjectEx),
            hle_export!(WaitForMultipleObjects),
            hle_export!(WaitForMultipleObjectsEx),
            hle_export!(SignalObjectAndWait),
            hle_export!(PulseEvent),
            hle_export!(RegisterWaitForSingleObject),
            hle_export!(SetThreadpoolWait),
            hle_export!(DuplicateHandle),
            hle_export!(CloseHandle),
        ],
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, WAIT_OBJECT_0, WAIT_TIMEOUT};

    use super::*;

    /// An event that the title's own calls have made one of ours.
    fn event() -> Handle {
        let event = CreateEventW(null(), 0, 0, null());
        for _ in 0..200 {
            assert_eq!(SetEvent(event), 1);
            assert_eq!(WaitForSingleObject(event, 1000), WAIT_OBJECT_0);
        }
        event
    }

    /// Whether the host's event is set, which it is not while the event is ours.
    fn host_has(event: Handle) -> bool {
        // SAFETY: the test's event.
        unsafe { host::WaitForSingleObject(event, 0) == WAIT_OBJECT_0 }
    }

    /// Every call that needs the host's event finds it as the title left it.
    #[test]
    fn each_other_call_gets_the_hosts_event() {
        static CALLED: AtomicU32 = AtomicU32::new(0);
        unsafe extern "system" fn called(_: *mut c_void, _: bool) {
            CALLED.fetch_add(1, SeqCst);
        }
        let never = event();
        // SAFETY: plain calls on the test's events.
        unsafe {
            let e = event();
            SetEvent(e);
            assert!(!host_has(e), "ours: the host knows nothing of it");
            assert_eq!(WaitForSingleObjectEx(e, 0, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObjectEx(e, 1, 0), WAIT_TIMEOUT);
            SetEvent(e);
            assert_eq!(WaitForSingleObjectEx(e, 0, 1), WAIT_OBJECT_0, "alertable");
            SetEvent(e);
            assert!(host_has(e), "the host's from then on");
            CloseHandle(e);

            for all in [0, 1] {
                let two = [event(), event()];
                SetEvent(two[1]);
                assert_eq!(WaitForMultipleObjects(2, two.as_ptr(), 0, 0), WAIT_OBJECT_0 + 1);
                assert_eq!(WaitForMultipleObjects(2, two.as_ptr(), all, 0), WAIT_TIMEOUT);
                SetEvent(two[0]);
                SetEvent(two[1]);
                assert_eq!(WaitForMultipleObjectsEx(2, two.as_ptr(), 1, 0, 0), WAIT_OBJECT_0);
                two.iter().for_each(|&e| assert_eq!(CloseHandle(e), 1));
            }
            let two = [event(), event()];
            SetEvent(two[0]);
            SetEvent(two[1]);
            assert_eq!(WaitForMultipleObjectsEx(2, two.as_ptr(), 1, 0, 0), WAIT_OBJECT_0);
            two.iter().for_each(|&e| assert_eq!(CloseHandle(e), 1));

            let two = [event(), event()];
            SetEvent(two[1]);
            assert_eq!(SignalObjectAndWait(two[0], two[1], 0, 0), WAIT_OBJECT_0);
            assert!(host_has(two[0]));
            two.iter().for_each(|&e| assert_eq!(CloseHandle(e), 1));

            let e = event();
            assert_eq!(PulseEvent(e), 1);
            assert_eq!(WaitForSingleObject(e, 0), WAIT_TIMEOUT);
            CloseHandle(e);

            let (e, mut other) = (event(), null_mut());
            SetEvent(e);
            let this = host::GetCurrentProcess();
            assert_ne!(DuplicateHandle(this, e, this, &mut other, 0, 0, DUPLICATE_SAME_ACCESS), 0);
            assert!(host_has(other));
            SetEvent(e);
            assert!(host_has(other));
            CloseHandle(other);
            CloseHandle(e);

            let (e, mut registered) = (event(), null_mut());
            assert_ne!(RegisterWaitForSingleObject(&mut registered, e, Some(called), null(), u32::MAX, host::WT_EXECUTEONLYONCE), 0);
            SetEvent(e);
            for _ in 0..2000 {
                if CALLED.load(SeqCst) != 0 {
                    break;
                }
                host::Sleep(1);
            }
            assert_eq!(CALLED.load(SeqCst), 1);
            host::UnregisterWaitEx(registered, usize::MAX as Handle);
            CloseHandle(e);
            ResetEvent(never);
            assert_eq!(WaitForSingleObject(never, 0), WAIT_TIMEOUT);
            CloseHandle(never);
            // Each way to make one, set at first and not.
            handles::SetLastError(7);
            for set in [0, 1] {
                let made = [
                    CreateEventA(null(), 0, set, null()),
                    CreateEventW(null(), 0, set, null()),
                    CreateEventExA(null(), null(), 2 * set as u32, host::EVENT_ALL_ACCESS),
                    CreateEventExW(null(), null(), 2 * set as u32, host::EVENT_ALL_ACCESS),
                ];
                for e in made {
                    assert_eq!(WaitForSingleObject(e, 0), if set == 1 { WAIT_OBJECT_0 } else { WAIT_TIMEOUT });
                    assert_eq!(WaitForSingleObject(e, 0), WAIT_TIMEOUT);
                    assert_eq!(CloseHandle(e), 1);
                }
            }
            let named = [CreateEventA(null(), 0, 0, c"winmac own events".as_ptr().cast()), CreateEventA(null(), 0, 0, c"winmac own events".as_ptr().cast())];
            assert_eq!(handles::GetLastError(), handles::ERROR_ALREADY_EXISTS);
            for _ in 0..200 {
                SetEvent(named[0]);
                assert_eq!(WaitForSingleObject(named[1], 1000), WAIT_OBJECT_0, "one event with two handles");
            }
            named.iter().for_each(|&e| assert_eq!(CloseHandle(e), 1));
            assert_eq!(WaitForSingleObject(null_mut(), 1), u32::MAX, "no object");
            assert_eq!(SetEvent(null_mut()), 0);
        }
    }

    #[test]
    fn the_module_binds_what_touches_an_event() {
        let module = module();
        assert_eq!(module.exports.len(), 16);
        for dll in ["KERNEL32.dll", "api-ms-win-core-synch-l1-2-0.dll", "api-ms-win-core-handle-l1-1-0.dll", "kernelbase.dll"] {
            assert!(module.serves(dll), "{dll}");
        }
        assert_eq!(on(), std::env::var_os("WINMAC_OWN_EVENTS").is_some_and(|v| v != "0"), "off without the switch");
    }
}
