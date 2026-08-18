//! Windows Firewall rule management for the AudioBridge server.
//!
//! The server must be reachable from phones on the LAN, so it needs an inbound
//! allow rule on the private profile scoped to the executable. Adding or
//! removing a rule requires elevation, so we shell out to PowerShell's
//! `Start-Process -Verb RunAs`, which triggers a single UAC prompt (intended).
//! `netsh` and `powershell` are OS-provided, so no extra dependencies.
//!
//! On non-Windows these functions are no-op stubs so the crate still compiles
//! cross-platform.

use std::process::Command;

/// The name of the firewall rule.
const RULE_NAME: &str = "AudioBridge";

/// Whether the "AudioBridge" firewall rule already exists.
///
/// Runs `netsh advfirewall firewall show rule name="AudioBridge"` and treats a
/// zero exit code as "present". Any failure (including "no rules match") is
/// treated as not present.
#[cfg(windows)]
pub fn rule_exists() -> bool {
    Command::new("netsh")
        .args([
            "advfirewall",
            "firewall",
            "show",
            "rule",
            "name=AudioBridge",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub fn rule_exists() -> bool {
    false
}

/// Add an inbound allow rule for the current executable on the private
/// profile. Spawns an elevated `netsh` via PowerShell (`Start-Process -Verb
/// RunAs -Wait`), which triggers one UAC prompt. Returns whether the elevated
/// process reported success.
#[cfg(windows)]
pub fn install_rule() -> bool {
    let Some(exe) = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
    else {
        return false;
    };
    // The program path is double-quoted inside the single-quoted PowerShell
    // argument so paths with spaces survive Start-Process's argument joining.
    let args = format!(
        "advfirewall firewall add rule name={RULE_NAME} dir=in action=allow program=\"{exe}\" profile=private"
    );
    elevated_netsh(&args)
}

#[cfg(not(windows))]
pub fn install_rule() -> bool {
    false
}

/// Remove the "AudioBridge" firewall rule. Same elevated pattern as
/// [`install_rule`]; returns whether the elevated process reported success.
#[cfg(windows)]
pub fn remove_rule() -> bool {
    elevated_netsh(&format!(
        "advfirewall firewall delete rule name={RULE_NAME}"
    ))
}

#[cfg(not(windows))]
pub fn remove_rule() -> bool {
    false
}

/// Run an elevated `netsh` command via PowerShell's `Start-Process -Verb
/// RunAs -Wait` and report whether the PowerShell process exited successfully.
#[cfg(windows)]
fn elevated_netsh(args: &str) -> bool {
    let script = format!("Start-Process -FilePath netsh -ArgumentList '{args}' -Verb RunAs -Wait");
    Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
