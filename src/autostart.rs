use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

pub enum Action {
    Install,
    Uninstall,
    Start,
    Stop,
    Status,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    User,
    System,
}

pub fn execute(action: Action, config: &Path, scope: Scope) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos(action, config, scope)
    }
    #[cfg(target_os = "windows")]
    {
        windows(action, config, scope)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    bail!("autostart is supported only on macOS and Windows")
}

#[cfg(target_os = "macos")]
fn macos(action: Action, config: &Path, scope: Scope) -> Result<()> {
    use std::fs;
    let home = dirs::home_dir().context("cannot find home directory")?;
    let (label, plist, uid) = match scope {
        Scope::User => (
            "com.zanderzhng.logiflowlite",
            home.join("Library/LaunchAgents/com.zanderzhng.logiflowlite.plist"),
            unsafe { libc_getuid() },
        ),
        Scope::System => (
            "com.zanderzhng.logiflowlite.system",
            Path::new("/Library/LaunchAgents/com.zanderzhng.logiflowlite.system.plist")
                .to_path_buf(),
            console_uid()?,
        ),
    };
    let domain = format!("gui/{uid}");
    let service = format!("{domain}/{label}");
    match action {
        Action::Install => {
            let executable = std::env::current_exe()?;
            let configured = crate::config::load(config)?;
            let default_logs = crate::config::default_log_paths()?;
            let log_path = configured.log_path.unwrap_or(default_logs.0);
            let error_log_path = configured.error_log_path.unwrap_or(default_logs.1);
            let launchd_out = format!("{}.launchd", log_path.display());
            let launchd_err = format!("{}.launchd", error_log_path.display());
            fs::create_dir_all(plist.parent().unwrap())?;
            if let Some(parent) = log_path.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Some(parent) = error_log_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array><string>{}</string><string>--config</string><string>{}</string><string>run</string></array>
<key>RunAtLoad</key><true/><key>KeepAlive</key><true/><key>ThrottleInterval</key><integer>5</integer><key>ProcessType</key><string>Interactive</string>
<key>StandardOutPath</key><string>{}</string><key>StandardErrorPath</key><string>{}</string>
</dict></plist>
"#,
                label,
                xml_escape(&executable.display().to_string()),
                xml_escape(&config.display().to_string()),
                xml_escape(&launchd_out),
                xml_escape(&launchd_err)
            );
            fs::write(&plist, xml)?;
            if scope == Scope::System {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&plist, fs::Permissions::from_mode(0o644))?;
            }
            let _ = launchctl(&["bootout", &service]);
            bootstrap(&domain, &plist)?;
        }
        Action::Uninstall => {
            let _ = launchctl(&["bootout", &service]);
            if plist.exists() {
                fs::remove_file(plist)?;
            }
        }
        Action::Start => {
            if launchctl(&["print", &service])?.status.success() {
                checked("launchctl", &["kickstart", "-k", &service])?;
            } else {
                bootstrap(&domain, &plist)?;
            }
        }
        Action::Stop => {
            let _ = launchctl(&["bootout", &service]);
        }
        Action::Status => {
            let output = launchctl(&["print", &service])?;
            if output.status.success() {
                print!("{}", String::from_utf8_lossy(&output.stdout));
            } else {
                println!("LogiFlowLite autostart is not running");
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn console_uid() -> Result<u32> {
    let output = Command::new("/usr/bin/stat")
        .args(["-f", "%u", "/dev/console"])
        .output()?;
    if !output.status.success() {
        bail!("cannot determine the active console user");
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .context("invalid console user id")
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> Result<std::process::Output> {
    Ok(Command::new("/bin/launchctl").args(args).output()?)
}

#[cfg(target_os = "macos")]
fn bootstrap(domain: &str, plist: &Path) -> Result<()> {
    let path = plist.to_str().context("invalid LaunchAgent path")?;
    let mut last_error = String::new();
    for _ in 0..20 {
        let output = launchctl(&["bootstrap", domain, path])?;
        if output.status.success() {
            return Ok(());
        }
        last_error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    bail!("launchctl bootstrap failed: {last_error}")
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getuid() -> u32;
}
#[cfg(target_os = "macos")]
unsafe fn libc_getuid() -> u32 {
    unsafe { getuid() }
}

#[cfg(target_os = "windows")]
fn windows(action: Action, config: &Path, scope: Scope) -> Result<()> {
    if scope == Scope::System {
        return windows_system(action, config);
    }
    use std::fs;
    const TASK_NAME: &str = "LogiFlowLite";
    const TASK_PATH: &str = r"\Zanderzhng\";
    match action {
        Action::Install => {
            if !config.is_file() {
                bail!(
                    "configuration does not exist: {} (run `logiflowlite init` first)",
                    config.display()
                );
            }
            let executable = std::env::current_exe()?;
            let agent = windows_agent(&executable)?;
            let domain = std::env::var("USERDOMAIN").context("USERDOMAIN is not set")?;
            let user = std::env::var("USERNAME").context("USERNAME is not set")?;
            let account = format!("{domain}\\{user}");
            let script = format!(
                r#"$ErrorActionPreference = 'Stop'
$Action = New-ScheduledTaskAction -Execute '{}' -Argument '--config "{}"'
$Trigger = New-ScheduledTaskTrigger -AtLogOn -User '{}'
$Principal = New-ScheduledTaskPrincipal -UserId '{}' -LogonType Interactive -RunLevel Limited
$Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
$InstallerProcessId = {}
$Existing = Get-ScheduledTask -TaskName 'LogiFlowLite' -TaskPath '\Zanderzhng\' -ErrorAction SilentlyContinue
if ($null -ne $Existing) {{
    Stop-ScheduledTask -InputObject $Existing -ErrorAction SilentlyContinue
    for ($Attempt = 0; $Attempt -lt 100; $Attempt++) {{
        $OtherInstances = @(Get-Process -Name 'logiflowlite','logiflowlite-agent' -ErrorAction SilentlyContinue | Where-Object {{ $_.Id -ne $InstallerProcessId }})
        if ($OtherInstances.Count -eq 0) {{ break }}
        Start-Sleep -Milliseconds 100
    }}
    if ($OtherInstances.Count -ne 0) {{
        $OtherInstances | Stop-Process -Force
    }}
    Unregister-ScheduledTask -InputObject $Existing -Confirm:$false
}}
Register-ScheduledTask -TaskName 'LogiFlowLite' -TaskPath '\Zanderzhng\' -Action $Action -Trigger $Trigger -Principal $Principal -Settings $Settings | Out-Null
$OtherInstances = @(Get-Process -Name 'logiflowlite','logiflowlite-agent' -ErrorAction SilentlyContinue | Where-Object {{ $_.Id -ne $InstallerProcessId }})
if ($OtherInstances.Count -eq 0) {{
    Start-ScheduledTask -TaskName 'LogiFlowLite' -TaskPath '\Zanderzhng\'
}}
"#,
                ps_escape(&agent.display().to_string()),
                ps_escape(&config.display().to_string()),
                ps_escape(&account),
                ps_escape(&account),
                std::process::id(),
            );
            let definition =
                std::env::temp_dir().join(format!("logiflowlite-task-{}.ps1", std::process::id()));
            fs::write(&definition, script)?;
            let result = checked(
                "powershell.exe",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                    definition.to_str().context("invalid temporary task path")?,
                ],
            );
            let _ = fs::remove_file(definition);
            result?;
        }
        Action::Uninstall => {
            powershell(&format!(
                "$Task = Get-ScheduledTask -TaskName '{TASK_NAME}' -TaskPath '{TASK_PATH}' -ErrorAction SilentlyContinue; if ($null -ne $Task) {{ Stop-ScheduledTask -InputObject $Task -ErrorAction SilentlyContinue; Unregister-ScheduledTask -InputObject $Task -Confirm:$false }}"
            ))?;
        }
        Action::Start => powershell(&format!(
            "Start-ScheduledTask -TaskName '{TASK_NAME}' -TaskPath '{TASK_PATH}'"
        ))?,
        Action::Stop => powershell(&format!(
            "$Task = Get-ScheduledTask -TaskName '{TASK_NAME}' -TaskPath '{TASK_PATH}' -ErrorAction SilentlyContinue; if ($null -ne $Task) {{ Stop-ScheduledTask -InputObject $Task -ErrorAction SilentlyContinue }}"
        ))?,
        Action::Status => powershell(&format!(
            "$Task = Get-ScheduledTask -TaskName '{TASK_NAME}' -TaskPath '{TASK_PATH}' -ErrorAction SilentlyContinue; if ($null -eq $Task) {{ Write-Output 'LogiFlowLite autostart is not installed' }} else {{ $Task | Select-Object TaskPath,TaskName,State; Get-ScheduledTaskInfo -InputObject $Task | Select-Object LastRunTime,LastTaskResult,NextRunTime }}"
        ))?,
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_system(action: Action, config: &Path) -> Result<()> {
    const RUN_KEY: &str = r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "LogiFlowLite";
    let executable = std::env::current_exe()?;
    let agent = executable.with_file_name("logiflowlite-agent.exe");
    let command = format!("\"{}\" --config \"{}\"", agent.display(), config.display());
    match action {
        Action::Install => {
            if !config.is_file() {
                bail!("configuration does not exist: {}", config.display());
            }
            windows_agent(&executable)?;
            checked(
                "reg.exe",
                &[
                    "ADD", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &command, "/f",
                ],
            )?;
        }
        Action::Uninstall => {
            let output = Command::new("reg.exe")
                .args(["DELETE", RUN_KEY, "/v", VALUE_NAME, "/f"])
                .output()?;
            if !output.status.success()
                && !String::from_utf8_lossy(&output.stderr).contains("unable to find")
            {
                bail!("reg.exe failed with {}", output.status);
            }
        }
        Action::Start => {
            let agent = windows_agent(&executable)?;
            Command::new(agent).args(["--config"]).arg(config).spawn()?;
        }
        Action::Stop => powershell(
            "Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('logiflowlite.exe', 'logiflowlite-agent.exe') } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }",
        )?,
        Action::Status => {
            let status = Command::new("reg.exe")
                .args(["QUERY", RUN_KEY, "/v", VALUE_NAME])
                .status()?;
            if !status.success() {
                println!("LogiFlowLite machine autostart is not installed");
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_agent(executable: &Path) -> Result<std::path::PathBuf> {
    let agent = executable.with_file_name("logiflowlite-agent.exe");
    if !agent.is_file() {
        bail!("background agent does not exist: {}", agent.display());
    }
    Ok(agent)
}

#[cfg(target_os = "windows")]
fn powershell(script: &str) -> Result<()> {
    checked(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
}

fn checked(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program)
        .args(args)
        .status()
        .with_context(|| format!("cannot start {program}"))?;
    if !status.success() {
        bail!("{program} failed with {status}");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "windows")]
fn ps_escape(value: &str) -> String {
    value.replace('\'', "''")
}
