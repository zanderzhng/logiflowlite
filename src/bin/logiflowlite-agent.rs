#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            if let Ok((out, err)) = logiflowlite::config::default_log_paths() {
                logiflowlite::logging::configure(out, err);
            }
            logiflowlite::logging::error(format!("logiflowlite-agent: {error:#}"));
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "windows")]
fn run() -> anyhow::Result<i32> {
    use anyhow::{Context, bail};
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    struct Job(HANDLE);

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        bail!(
            "cannot create process job: {}",
            std::io::Error::last_os_error()
        );
    }
    let job = Job(handle);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let configured = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    };
    if configured == 0 {
        bail!(
            "cannot configure process job: {}",
            std::io::Error::last_os_error()
        );
    }

    let executable = std::env::current_exe()
        .context("cannot locate logiflowlite-agent")?
        .with_file_name("logiflowlite.exe");
    let mut child = std::os::windows::process::CommandExt::creation_flags(
        Command::new(&executable)
            .args(std::env::args_os().skip(1))
            .arg("run")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
        CREATE_NO_WINDOW,
    )
    .spawn()
    .with_context(|| format!("cannot start {}", executable.display()))?;
    let assigned = unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) };
    if assigned == 0 {
        let error = std::io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        bail!("cannot assign background process to job: {error}");
    }
    let status = child.wait().context("cannot wait for logiflowlite")?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("logiflowlite-agent is only supported on Windows");
    std::process::exit(1);
}
