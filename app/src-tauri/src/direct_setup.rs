//! Optional Windows setup. No user-controlled command, port or path comes from the webview.
//! The elevated instance exits before starting Tauri or opening a profile.
use std::os::windows::{ffi::OsStrExt, process::CommandExt};
use std::process::Command;
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, WaitForSingleObject},
    },
    UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
};

pub const SETUP: &str = "--prism-direct-setup";
const PORT: &str = "localport=53317";

const RULE_GROUPS: [(&str, &str, &str, &str); 3] = [
    (
        "Ethernet",
        "profile=any",
        "remoteip=169.254.0.0/16",
        "interfacetype=lan",
    ),
    (
        "Private Wi-Fi",
        "profile=private",
        "remoteip=localsubnet",
        "interfacetype=wireless",
    ),
    (
        "Private LAN",
        "profile=private",
        "remoteip=localsubnet",
        "interfacetype=lan",
    ),
];

fn rule_name(label: &str, proto: &str) -> String {
    format!("Prism Direct v2 - {label} {proto}")
}

fn correct_scope(addresses: &str, multicast: bool) -> bool {
    let mut network = false;
    let mut group = false;
    for item in addresses.split(',').map(str::trim) {
        match item {
            "169.254.0.0/255.255.0.0" | "169.254.0.0/16" => network = true,
            "224.0.0.167" | "224.0.0.167/255.255.255.255" | "224.0.0.167/32" => group = true,
            _ => return false,
        }
    }
    network && group == multicast
}

fn app_path(s: &str) -> String {
    // GetModuleFileNameW may return the extended DOS form of the same absolute path.
    let s = s.trim_matches('"');
    s.strip_prefix(r"\\?\").unwrap_or(s).to_lowercase()
}

#[derive(Default)]
struct Coverage {
    matching: usize,
    ethernet: usize,
    elsewhere: usize,
    found: usize,
}

impl Coverage {
    fn status(&self) -> &'static str {
        if self.matching == 6 {
            "ready"
        } else if self.ethernet == 2 {
            "ethernet"
        } else if self.found == 0 {
            "missing"
        } else if self.elsewhere == self.found {
            "moved"
        } else {
            "partial"
        }
    }
}

/// Inspect the system's persistent rules for this executable, never a saved "done" flag.
/// Run on a blocking thread and release the COM objects before leaving the apartment.
fn rules_for(exe: &std::path::Path) -> windows::core::Result<&'static str> {
    use windows::Win32::{
        NetworkManagement::WindowsFirewall::{
            INetFwPolicy2, NET_FW_ACTION_ALLOW, NET_FW_PROFILE2_ALL, NET_FW_PROFILE2_PRIVATE,
            NET_FW_RULE_DIR_IN, NetFwPolicy2,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
    };
    use windows::core::BSTR;
    // SAFETY: All COM calls run synchronously in this apartment. The closure drops
    // all interfaces on every return path before we balance CoInitializeEx.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = (|| {
            let policy: INetFwPolicy2 =
                CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            let rules = policy.Rules()?;
            let path = app_path(&exe.to_string_lossy());
            let mut coverage = Coverage::default();
            for (label, _, _, iface) in RULE_GROUPS {
                for (proto, number) in [("TCP", 6), ("UDP", 17)] {
                    let name = BSTR::from(rule_name(label, proto));
                    let r = match rules.Item(&name) {
                        Ok(r) => r,
                        Err(e) if e.code() == windows::core::HRESULT::from_win32(2) => {
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    coverage.found += 1;
                    if app_path(&r.ApplicationName()?.to_string()) != path {
                        coverage.elsewhere += 1;
                        continue;
                    }
                    let direct = label == "Ethernet";
                    let profile = if direct {
                        NET_FW_PROFILE2_ALL
                    } else {
                        NET_FW_PROFILE2_PRIVATE
                    };
                    if !r.Enabled()?.as_bool()
                        || r.Action()? != NET_FW_ACTION_ALLOW
                        || r.Direction()? != NET_FW_RULE_DIR_IN
                        || r.Profiles()? != profile.0
                        || r.Protocol()? != number
                        || r.LocalPorts()? != "53317"
                        || !r
                            .InterfaceTypes()?
                            .to_string()
                            .eq_ignore_ascii_case(iface.trim_start_matches("interfacetype="))
                    {
                        continue;
                    }
                    let remote = r.RemoteAddresses()?.to_string();
                    let local = r.LocalAddresses()?.to_string();
                    if direct {
                        if !correct_scope(&remote, false) || !correct_scope(&local, proto == "UDP")
                        {
                            continue;
                        }
                        coverage.ethernet += 1;
                    } else if !remote.eq_ignore_ascii_case("LocalSubnet") || local != "*" {
                        continue;
                    }
                    coverage.matching += 1;
                }
            }
            Ok(coverage.status())
        })();
        CoUninitialize();
        result
    }
}

pub fn configured() -> Result<&'static str, String> {
    let exe = std::env::current_exe().map_err(|_| "path")?;
    let read = || rules_for(&exe).map_err(|e| format!("rulesRead: {e}"));
    match read() {
        Ok("ready") => Ok("ready"),
        _ => {
            // Windows can briefly return an incomplete policy during login or a rule update.
            std::thread::sleep(std::time::Duration::from_millis(240));
            read()
        }
    }
}

// Independent opt-in for the portable Send window. Never replace the main app's startup entry.
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const ENTRY: &str = "Prism Direct Send";
pub const OPEN_SEND: &str = "--prism-direct-send";

fn login_command(exe: &std::path::Path) -> String {
    format!("\"{}\" --background {OPEN_SEND}", exe.display())
}

pub fn login(change: Option<bool>) -> Result<bool, String> {
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE},
    };
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let command = login_command(&std::env::current_exe().map_err(|_| "path")?);
    let key = match hkcu.open_subkey_with_flags(
        RUN,
        if change.is_some() {
            KEY_READ | KEY_SET_VALUE
        } else {
            KEY_READ
        },
    ) {
        Ok(key) => key,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && change == Some(true) => {
            hkcu.create_subkey(RUN).map_err(|_| "loginWrite")?.0
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("loginRead".into()),
    };
    let current = || {
        key.get_value::<String, _>(ENTRY)
            .is_ok_and(|v| v.eq_ignore_ascii_case(&command))
    };
    if let Some(enable) = change {
        if enable && !current() {
            if command.encode_utf16().count() >= 260 {
                return Err("loginPath".into());
            }
            key.set_value(ENTRY, &command).map_err(|_| "loginWrite")?;
        } else if !enable && current() {
            key.delete_value(ENTRY).map_err(|_| "loginWrite")?;
        }
    }
    Ok(current())
}

fn configure() -> std::io::Result<()> {
    let mut dir = [0u16; 512];
    // SAFETY: dir is writable for exactly the passed number of UTF-16 units.
    let n = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    if n == 0 || n >= dir.len() {
        return Err(std::io::Error::last_os_error());
    }
    let system = std::path::PathBuf::from(String::from_utf16_lossy(&dir[..n]));
    let exe = std::env::current_exe()?;
    let path = exe.to_str().ok_or_else(|| std::io::Error::other("path"))?;
    let run = |verb: &str, name: &str, args: &[&str]| {
        Command::new(system.join("netsh.exe"))
            .current_dir(&system)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["advfirewall", "firewall", verb, "rule", name])
            .args(args)
            .output()
            .map(|o| o.status.success())
    };
    for (label, profile, remote, iface) in RULE_GROUPS {
        for proto in ["TCP", "UDP"] {
            let name = format!("name={}", rule_name(label, proto));
            let exists = run("show", &name, &["dir=in"])?;
            let program = format!("program={path}");
            let protocol = format!("protocol={proto}");
            let mut args = vec!["dir=in"];
            if exists {
                args.push("new");
            }
            args.extend([
                "action=allow",
                "enable=yes",
                &program,
                &protocol,
                PORT,
                profile,
                remote,
                iface,
            ]);
            if label == "Ethernet" {
                args.push(if proto == "UDP" {
                    "localip=169.254.0.0/16,224.0.0.167"
                } else {
                    "localip=169.254.0.0/16"
                });
            }
            if !run(if exists { "set" } else { "add" }, &name, &args)? {
                return Err(std::io::Error::other("firewall rule rejected"));
            }
        }
    }
    Ok(())
}

pub fn setup_and_exit() -> ! {
    std::process::exit(if configure().is_ok() { 0 } else { 1 })
}

pub fn request() -> Result<(), String> {
    if configured()? == "ready" {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|_| "path")?;
    let path: Vec<_> = exe.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<_> = SETUP.encode_utf16().chain([0]).collect();
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: windows_sys::core::w!("runas"),
        lpFile: path.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: 1,
        ..Default::default()
    };
    // SAFETY: strings are nul-terminated and live through the synchronous Shell call.
    // The returned process handle is owned here and always closed after waiting.
    unsafe {
        if ShellExecuteExW(&mut launch) == 0 || launch.hProcess.is_null() {
            return Err("notApproved".into());
        }
        let mut code = 1;
        let ok = WaitForSingleObject(launch.hProcess, 60_000) == WAIT_OBJECT_0
            && GetExitCodeProcess(launch.hProcess, &mut code) != 0
            && code == 0;
        CloseHandle(launch.hProcess);
        if ok && configured()? == "ready" {
            Ok(())
        } else {
            Err("rulesFailed".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_rule_scopes() {
        assert!(correct_scope("169.254.0.0/255.255.0.0", false));
        assert!(correct_scope(
            "224.0.0.167/255.255.255.255,169.254.0.0/16",
            true
        ));
        assert!(!correct_scope("169.254.0.0/16", true));
        assert!(!correct_scope("169.254.0.0/16,10.0.0.0/8", false));
        assert!(!correct_scope("*", false));
        assert!(!correct_scope("169.254.2.3", false));
    }

    #[test]
    fn distinguishes_partial_rules_from_a_new_install() {
        assert_eq!(Coverage::default().status(), "missing");
        let mut c = Coverage {
            matching: 2,
            ethernet: 2,
            found: 2,
            elsewhere: 0,
        };
        assert_eq!(c.status(), "ethernet");
        c.ethernet = 1;
        assert_eq!(c.status(), "partial");
    }

    #[test]
    fn quoted_login_command() {
        assert_eq!(
            login_command(std::path::Path::new(r"C:\My Apps\prism.exe")),
            r#""C:\My Apps\prism.exe" --background --prism-direct-send"#
        );
    }

    #[test]
    #[ignore = "Requires local Direct rules for PRISM_TEST_INSTALLED_EXE; read-only"]
    fn existing_rules_without_elevation() {
        let path = std::path::PathBuf::from(std::env::var_os("PRISM_TEST_INSTALLED_EXE").unwrap());
        assert_eq!(rules_for(&path).unwrap(), "ready");
        assert_eq!(rules_for(&path.canonicalize().unwrap()).unwrap(), "ready");
        assert_eq!(
            rules_for(&path.with_file_name("other.exe")).unwrap(),
            "moved"
        );
    }
}
