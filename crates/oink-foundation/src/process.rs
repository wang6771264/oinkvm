//! Process startup policy shared by Oink executables.

/// Set Windows process scheduling to Normal and opt out of EcoQoS / timer-resolution
/// throttling; other platforms are unchanged.
///
/// Call as the first action in `main`, before argument dispatch (including
/// `--autostart`, `--service` and same-executable helpers), logging or application
/// threads. A failure must be reported by the caller before continuing startup.
/// This does not change relative thread priority settings, priority boosts or
/// audio MMCSS.
pub fn initialize_priority() -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, NORMAL_PRIORITY_CLASS, SetPriorityClass};
        // Task Scheduler defaults to Priority 7 (BelowNormal); Windows inherits
        // Idle/BelowNormal from a launcher unless explicitly overridden. Setting a
        // child's class after spawning is too late: it may
        // already have spawned its own host. Normalize at every entry point,
        // including helper dispatch, so unrelated launchers cannot set our policy.
        // Reproduced with Task Scheduler on Windows 11. Normal restores ordinary
        // scheduling; High/Realtime would let unrelated UI/network/logging work
        // compete with other apps and system work. Per-thread/MMCSS scheduling
        // remains the subsystem's decision.
        // SAFETY: the pseudo-handle refers to this process and needs no closing;
        // NORMAL_PRIORITY_CLASS is a documented, non-realtime scheduling class.
        if unsafe { SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        disable_power_throttling();
    }
    Ok(())
}

/// Opt out of Windows 11 EcoQoS (execution speed throttling) and timer-resolution
/// throttling for windowless background/helper processes. Best-effort on older Windows.
#[cfg(windows)]
pub fn disable_power_throttling() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
        SetProcessInformation,
    };
    let full = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        StateMask: 0,
    };
    // SAFETY: pseudo-handle and ABI-sized PROCESS_POWER_THROTTLING_STATE on stack.
    let ok = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const full).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    if ok == 0 {
        // Windows 10 does not recognize IGNORE_TIMER_RESOLUTION; retry execution speed alone.
        let legacy = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        // SAFETY: same pseudo-handle and ABI-sized struct on stack.
        unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw const legacy).cast(),
                size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }
    }
}

/// Dynamically toggle MWB-style realtime process priority for the backend / helper process.
/// Without SeIncreaseBasePriorityPrivilege, Windows caps REALTIME_PRIORITY_CLASS to
/// HIGH_PRIORITY_CLASS (matching MWB). Always reverts to NORMAL_PRIORITY_CLASS when off.
pub fn set_realtime_mode(enabled: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, REALTIME_PRIORITY_CLASS, SetPriorityClass,
        };
        disable_power_throttling();
        let target = if enabled {
            REALTIME_PRIORITY_CLASS
        } else {
            NORMAL_PRIORITY_CLASS
        };
        // SAFETY: pseudo-handle for current process.
        if unsafe { SetPriorityClass(GetCurrentProcess(), target) } == 0 {
            if enabled {
                // SAFETY: fallback to HIGH_PRIORITY_CLASS if REALTIME is rejected.
                if unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) } == 0 {
                    return Err(std::io::Error::last_os_error());
                }
            } else {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = enabled;
    Ok(())
}
