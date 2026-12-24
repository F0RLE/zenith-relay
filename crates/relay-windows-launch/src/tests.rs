use super::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};

#[test]
fn primary_cancels_a_waiter_and_excludes_late_logon_starts() {
    let name = format!(r"Local\RelaySessionTest-{}", std::process::id());
    let watcher = Session::waiter(&name).unwrap().unwrap();
    assert!(!watcher.stopped());
    assert!(Session::waiter(&name).unwrap().is_none());
    let primary = Session::primary(&name).unwrap();
    assert!(!pump(&watcher, 0, 500, |_| true).unwrap());
    assert!(watcher.stopped());
    drop(watcher);
    assert!(Session::waiter(&name).unwrap().is_none());
    drop(primary);
    assert!(Session::waiter(&name).unwrap().is_some());
}

#[test]
fn hidden_fixture_window_delivers_real_desktop_creation_event() {
    check_notifications().unwrap();
    let name = format!(r"Local\RelayWindowTest-{}", std::process::id());
    let session = Session::waiter(&name).unwrap().unwrap();
    let _hook = Hook::install(EVENT_OBJECT_CREATE).unwrap();
    // SAFETY: built-in STATIC class and a hidden, unowned top-level window
    // created and destroyed on this thread. No UI or other app is launched.
    let window = unsafe {
        CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            null(),
            0,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!window.is_null());
    let exe = std::env::current_exe().unwrap();
    let received = pump(&session, 0, 2000, |process| {
        process.pid == std::process::id() && process.path == exe && process.created != 0
    });
    // SAFETY: this is the fixture HWND created above.
    unsafe { DestroyWindow(window) };
    assert!(received.unwrap());
}
