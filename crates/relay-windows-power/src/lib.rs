#![cfg(windows)]

use std::{
    ffi::c_void,
    ptr::null_mut,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    System::{
        Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, GetPwrCapabilities, POWERBROADCAST_SETTING,
            PowerRegisterSuspendResumeNotification, PowerSettingRegisterNotification,
            SYSTEM_POWER_CAPABILITIES,
        },
        SystemServices::GUID_SESSION_DISPLAY_STATUS,
    },
    UI::WindowsAndMessaging::{
        DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
        PBT_POWERSETTINGCHANGE,
    },
};

const STABILIZE: Duration = Duration::from_secs(15);
const CHECK_AGAIN: Duration = Duration::from_secs(30);
static POWER: Mutex<PowerState> = Mutex::new(PowerState::new());

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wake {
    Active,
    Suspended,
    Unattended,
}

enum Event {
    Suspend,
    ResumeAutomatic,
    ResumeInteractive,
    Display(bool),
}

struct PowerState {
    wake: Wake,
    modern_standby: bool,
    display_off: bool,
    stable_at: Option<Instant>,
}

impl PowerState {
    const fn new() -> Self {
        Self {
            wake: Wake::Active,
            modern_standby: false,
            display_off: false,
            stable_at: None,
        }
    }

    fn observe(&mut self, event: Event, now: Instant) {
        match event {
            Event::Suspend => self.wake = Wake::Suspended,
            Event::ResumeAutomatic => {
                self.wake = if self.modern_standby {
                    Wake::Active
                } else {
                    Wake::Unattended
                };
                self.stable_at = Some(now + STABILIZE);
            }
            Event::ResumeInteractive => {
                self.wake = Wake::Active;
                self.stable_at = Some(now + STABILIZE);
            }
            Event::Display(on) if self.modern_standby => {
                if self.display_off && on {
                    self.stable_at = Some(now + STABILIZE);
                }
                self.display_off = !on;
            }
            Event::Display(_) => {}
        }
    }

    fn refresh_delay(&self, now: Instant) -> Option<Duration> {
        if self.wake != Wake::Active || (self.modern_standby && self.display_off) {
            return Some(CHECK_AGAIN);
        }
        self.stable_at
            .map(|stable| stable.saturating_duration_since(now))
            .filter(|delay| !delay.is_zero())
    }
}

fn power() -> MutexGuard<'static, PowerState> {
    POWER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Install once, before any renewable session is used. The subscriptions and
/// their callback descriptor live for the process, including tray-only mode.
pub fn start() -> Result<(), u32> {
    static STARTED: OnceLock<Result<(), u32>> = OnceLock::new();
    *STARTED.get_or_init(|| {
        let mut capabilities = SYSTEM_POWER_CAPABILITIES::default();
        // SAFETY: `capabilities` is writable for the entire call.
        let modern_standby = unsafe { GetPwrCapabilities(&mut capabilities) } && capabilities.AoAc;
        power().modern_standby = modern_standby;
        let callback = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(notify),
            Context: null_mut(),
        }));
        let recipient = std::ptr::from_mut(callback).cast();
        let mut registration = null_mut();
        // SAFETY: the descriptor is immutable and valid until process exit,
        // and Windows writes the subscription handle during registration.
        let suspend = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                recipient,
                &mut registration,
            )
        };
        if modern_standby {
            // SAFETY: same descriptor and output contract as above. This
            // setting delivers user-session display changes on Modern Standby.
            let display = unsafe {
                PowerSettingRegisterNotification(
                    &GUID_SESSION_DISPLAY_STATUS,
                    DEVICE_NOTIFY_CALLBACK,
                    recipient,
                    &mut registration,
                )
            };
            if display != 0 {
                power().modern_standby = false;
                return Err(display);
            }
        }
        if suspend == 0 { Ok(()) } else { Err(suspend) }
    })
}

pub fn refresh_delay() -> Option<Duration> {
    power().refresh_delay(Instant::now())
}

unsafe extern "system" fn notify(
    _context: *const c_void,
    kind: u32,
    setting: *const c_void,
) -> u32 {
    let event = match kind {
        PBT_APMSUSPEND => Event::Suspend,
        PBT_APMRESUMEAUTOMATIC => Event::ResumeAutomatic,
        PBT_APMRESUMESUSPEND => Event::ResumeInteractive,
        PBT_POWERSETTINGCHANGE if !setting.is_null() => {
            let value = setting.cast::<POWERBROADCAST_SETTING>();
            // SAFETY: on this event Windows provides a POWERBROADCAST_SETTING
            // header followed by DataLength bytes valid during the callback.
            let display = unsafe {
                if (*value).DataLength != size_of::<u32>() as u32 {
                    return 0;
                }
                (&raw const (*value).Data).cast::<u32>().read_unaligned()
            };
            match display {
                0 => Event::Display(false),
                1 | 2 => Event::Display(true),
                _ => return 0,
            }
        }
        _ => return 0,
    };
    let mut state = power();
    state.observe(event, Instant::now());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siwc_refresh_waits_for_interactive_resume_then_stabilization() {
        let now = Instant::now();
        let mut state = PowerState::new();
        assert_eq!(state.refresh_delay(now), None);
        state.observe(Event::Suspend, now);
        assert_eq!(state.refresh_delay(now + STABILIZE), Some(CHECK_AGAIN));
        state.observe(Event::ResumeAutomatic, now + STABILIZE);
        assert_eq!(
            state.refresh_delay(now + 2 * CHECK_AGAIN),
            Some(CHECK_AGAIN)
        );
        let wake = now + 2 * CHECK_AGAIN;
        state.observe(Event::ResumeInteractive, wake);
        assert_eq!(state.refresh_delay(wake), Some(STABILIZE));
        assert_eq!(state.refresh_delay(wake + STABILIZE), None);
    }

    #[test]
    fn siwc_refresh_uses_display_wake_on_modern_standby() {
        let now = Instant::now();
        let mut state = PowerState::new();
        state.modern_standby = true;
        state.observe(Event::Display(false), now);
        state.observe(Event::ResumeAutomatic, now);
        let wake = now + CHECK_AGAIN;
        assert_eq!(state.refresh_delay(wake), Some(CHECK_AGAIN));
        state.observe(Event::Display(true), wake);
        assert_eq!(state.refresh_delay(wake), Some(STABILIZE));
        state.observe(Event::Display(true), wake + Duration::from_secs(1));
        assert_eq!(state.refresh_delay(wake + STABILIZE), None);
    }
}
