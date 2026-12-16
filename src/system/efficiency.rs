use std::mem::size_of;
use std::ptr;

use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessInformation, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
    SetProcessInformation,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, IsIconic};

/// Changes the launcher's Windows QoS on focus transitions, with no polling timer.
#[derive(Default)]
pub(crate) struct BackgroundEfficiency {
    original: Option<PROCESS_POWER_THROTTLING_STATE>,
    unsupported: bool,
}

impl BackgroundEfficiency {
    pub(crate) fn sync(&mut self, allowed: bool) {
        if !allowed || launcher_is_foreground() {
            self.restore();
        } else if self.original.is_none() && !self.unsupported {
            match enable_eco_qos() {
                Ok(original) => self.original = Some(original),
                Err(_) => self.unsupported = true,
            }
        }
    }

    pub(crate) fn restore(&mut self) {
        if let Some(original) = self.original
            && set_power_state(&original).is_ok()
        {
            self.original = None;
        }
    }
}

impl Drop for BackgroundEfficiency {
    fn drop(&mut self) {
        self.restore();
    }
}

fn launcher_is_foreground() -> bool {
    // SAFETY: These APIs only query the foreground window. The output pointer
    // refers to a local process ID and is valid for the duration of the call.
    unsafe {
        let window = GetForegroundWindow();
        let mut owner = 0;
        !window.0.is_null()
            && GetWindowThreadProcessId(window, Some(&mut owner)) != 0
            && owner == std::process::id()
            && !IsIconic(window).as_bool()
    }
}

fn enable_eco_qos() -> windows::core::Result<PROCESS_POWER_THROTTLING_STATE> {
    let mut original = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ..Default::default()
    };
    // SAFETY: This reads our own process policy into a correctly sized structure.
    unsafe {
        GetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            ptr::from_mut(&mut original).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )?;
    }
    let eco = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: original.ControlMask | PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: original.StateMask | PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    };
    set_power_state(&eco)?;
    Ok(original)
}

fn set_power_state(state: &PROCESS_POWER_THROTTLING_STATE) -> windows::core::Result<()> {
    // SAFETY: This sets the current process policy using a valid structure of
    // the required size. The pseudo-handle returned by GetCurrentProcess is borrowed.
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            ptr::from_ref(state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
}
