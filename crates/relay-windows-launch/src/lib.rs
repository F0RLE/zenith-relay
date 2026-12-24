//! Session-local Win32 window notifications. The Desktop owns client identity,
//! preferences and launch policy. No code runs inside the observed programs.
#![cfg(windows)]

use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE, HWND,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::Threading::{
        CreateEventW, GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
        SetEvent, WaitForSingleObject,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, EnumWindows, GA_ROOT,
            GetAncestor, GetWindowThreadProcessId, IsWindowVisible, MSG, MWMO_INPUTAVAILABLE,
            MsgWaitForMultipleObjectsEx, OBJID_WINDOW, PM_REMOVE, PeekMessageW, PostThreadMessageW,
            QS_ALLINPUT, WINEVENT_OUTOFCONTEXT, WM_APP, WM_QUIT,
        },
    },
};

/// One waiter per interactive session. The primary signals and holds the same
/// event so even a delayed logon invocation cannot start a second waiter.
pub struct Session(OwnedHandle);

impl Session {
    fn open(name: &str) -> io::Result<(Self, bool)> {
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated name, default security, non-inheritable handle.
        let raw = unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: read this thread's error before another system call.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: CreateEventW returned a new owned handle, even for an existing event.
        Ok((Self(unsafe { OwnedHandle::from_raw_handle(raw) }), existed))
    }

    pub fn primary(name: &str) -> io::Result<Self> {
        let (session, _) = Self::open(name)?;
        // SAFETY: the event is live for this call.
        if unsafe { SetEvent(session.0.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(session)
    }

    pub fn waiter(name: &str) -> io::Result<Option<Self>> {
        let (session, existed) = Self::open(name)?;
        Ok((!existed).then_some(session))
    }

    pub fn stopped(&self) -> bool {
        // SAFETY: the event is borrowed, not closed, during the wait.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) != WAIT_TIMEOUT }
    }
}

/// The parent still holds its primary event and single-instance lock when
/// spawning the helper. Wait for both to be released before taking ownership.
pub fn wait_for_exit(pid: u32) -> io::Result<()> {
    // SAFETY: synchronization access only; no signal or process mutation.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(())
        } else {
            Err(error)
        };
    }
    // SAFETY: non-null owned handle, borrowed for the bounded wait only.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 15_000) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => Err(io::ErrorKind::TimedOut.into()),
        _ => Err(io::Error::last_os_error()),
    }
}

pub struct WindowProcess {
    pub pid: u32,
    pub path: PathBuf,
    pub created: u64,
}

fn creation_time(process: HANDLE) -> io::Result<u64> {
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: valid process handle and four distinct writable FILETIMEs.
    if unsafe { GetProcessTimes(process, &mut start, &mut end, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
}

fn window_process(window: HWND) -> Option<WindowProcess> {
    let mut pid = 0;
    // SAFETY: Windows validates the (possibly stale) HWND. No window data is read.
    unsafe {
        if window.is_null() || GetAncestor(window, GA_ROOT) != window {
            return None;
        }
        GetWindowThreadProcessId(window, &mut pid);
    }
    if pid == 0 {
        return None;
    }
    // SAFETY: limited query access only. The handle stays live across both queries.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: OpenProcess returned an owned, non-null handle.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: length is the capacity in UTF-16 code units on input.
    if unsafe { QueryFullProcessImageNameW(raw, 0, path.as_mut_ptr(), &mut length) } == 0 {
        return None;
    }
    Some(WindowProcess {
        pid,
        path: OsString::from_wide(&path[..length as usize]).into(),
        created: creation_time(process.as_raw_handle()).ok()?,
    })
}

/// Post only the HWND. Do not run application code in a re-entrant hook.
unsafe extern "system" fn created(
    _: HWINEVENTHOOK,
    _: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object == OBJID_WINDOW && child == 0 && !window.is_null() {
        // SAFETY: out-of-context callbacks run on the installing thread.
        unsafe {
            let thread = windows_sys::Win32::System::Threading::GetCurrentThreadId();
            PostThreadMessageW(thread, WM_APP, window as usize, 0);
        }
    }
}

unsafe extern "system" fn existing(window: HWND, _: isize) -> i32 {
    // SAFETY: the HWND is provided by EnumWindows on the calling thread.
    unsafe {
        if IsWindowVisible(window) != 0 {
            created(null_mut(), 0, window, OBJID_WINDOW, 0, 0, 0);
        }
    }
    1
}

struct Hook(HWINEVENTHOOK);

impl Hook {
    fn install(event: u32) -> io::Result<Self> {
        // SAFETY: static callback, current desktop only, no DLL injection.
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                null_mut(),
                Some(created),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(hook))
    }
}

/// Probe the same notifications before committing an opt-in. Use a dedicated
/// thread so no hook messages can be left in the main application's queue.
pub fn check_notifications() -> io::Result<()> {
    std::thread::Builder::new()
        .spawn(|| {
            let _create = Hook::install(EVENT_OBJECT_CREATE)?;
            let _show = Hook::install(EVENT_OBJECT_SHOW)?;
            Ok(())
        })?
        .join()
        .map_err(|_| io::Error::other("window notification check failed"))?
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: Hook is not Send; unhook on the thread that installed it.
        unsafe { UnhookWinEvent(self.0) };
    }
}

/// Wait on a dedicated helper thread until an accepted client opens or the
/// primary takes over. A late Windows logon can miss already visible windows;
/// after explicit Quit, ignore every process older than this helper instead.
pub fn wait_for_client(
    session: &Session,
    after_quit: bool,
    accept: impl FnMut(WindowProcess) -> bool,
) -> io::Result<bool> {
    let _create = Hook::install(EVENT_OBJECT_CREATE)?;
    let _show = Hook::install(EVENT_OBJECT_SHOW)?;
    let cutoff = if after_quit {
        // SAFETY: the pseudo-handle is valid for the running helper.
        creation_time(unsafe { GetCurrentProcess() })?
    } else {
        0
    };
    // Also cover clients opened between helper creation and hook installation.
    // SAFETY: enumeration is synchronous and the callback takes no user data.
    unsafe { EnumWindows(Some(existing), 0) };
    pump(session, cutoff, INFINITE, accept)
}

fn pump(
    session: &Session,
    cutoff: u64,
    timeout: u32,
    mut accept: impl FnMut(WindowProcess) -> bool,
) -> io::Result<bool> {
    let event = session.0.as_raw_handle();
    loop {
        // SAFETY: event is held by the caller for the duration of the loop.
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(1, &event, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        match result {
            WAIT_OBJECT_0 | WAIT_TIMEOUT => return Ok(false),
            1 => {}
            _ => return Err(io::Error::last_os_error()),
        }
        let mut message = MSG::default();
        // SAFETY: the thread owns the message queue and MSG storage.
        while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if session.stopped() || message.message == WM_QUIT {
                return Ok(false);
            }
            if message.hwnd.is_null() && message.message == WM_APP {
                if let Some(process) = window_process(message.wParam as HWND)
                    && process.created >= cutoff
                    && accept(process)
                {
                    return Ok(true);
                }
            } else {
                // SAFETY: message was retrieved from this thread's own queue.
                unsafe { DispatchMessageW(&message) };
            }
        }
    }
}

#[cfg(test)]
mod tests;
