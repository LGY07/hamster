//! LocalSystem SCM broker. The daemon runs as SYSTEM in the console session.
use crate::{Error, Result, config::Config};
use std::{
    ffi::{OsStr, c_void},
    fs::{File, OpenOptions},
    io::Write,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_SERVICE_DOES_NOT_EXIST, GetLastError, LocalFree, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Security::{
        AdjustTokenPrivileges, Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
        DuplicateTokenEx, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
        SE_PRIVILEGE_ENABLED, SE_TCB_NAME, SECURITY_ATTRIBUTES, SecurityImpersonation,
        SetTokenInformation, TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE,
        TOKEN_PRIVILEGES, TOKEN_QUERY, TokenPrimary, TokenSessionId,
    },
    System::{
        Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
        JobObjects::*,
        RemoteDesktop::WTSGetActiveConsoleSessionId,
        Services::*,
        Threading::*,
    },
};

const NAME: &str = "HamsterWheel";
static CONFIG: OnceLock<PathBuf> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain(Some(0)).collect()
}

// CommandLineToArgvW / CRT quoting, including runs of backslashes before quotes/end.
fn quote(value: &OsStr) -> Vec<u16> {
    let mut out = vec![b'"' as u16];
    let mut slashes = 0;
    for c in value.encode_wide() {
        if c == b'\\' as u16 {
            slashes += 1;
            continue;
        }
        out.extend(std::iter::repeat_n(
            b'\\' as u16,
            slashes * if c == b'"' as u16 { 2 } else { 1 },
        ));
        if c == b'"' as u16 {
            out.push(b'\\' as u16);
        }
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
    out.push(b'"' as u16);
    out
}

fn command_line(args: &[&OsStr]) -> Vec<u16> {
    let mut out = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i != 0 {
            out.push(b' ' as u16);
        }
        out.extend(quote(arg));
    }
    out.push(0);
    out
}

fn sc(args: &[&OsStr]) -> Result<()> {
    let status = Command::new("sc.exe").args(args).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Backend(format!(
            "Windows service operation failed: {status}; installation/removal/start/stop require an elevated terminal"
        )))
    }
}

pub(super) fn install(config: &Path) -> Result<()> {
    let exe = std::env::current_exe()?;
    let line = command_line(&[
        exe.as_os_str(),
        OsStr::new("service"),
        OsStr::new("host"),
        OsStr::new("--config"),
        config.as_os_str(),
    ]);
    let binary = std::ffi::OsString::from_wide(&line[..line.len() - 1]);
    sc(&[
        OsStr::new("create"),
        OsStr::new(NAME),
        OsStr::new("binPath="),
        &binary,
        OsStr::new("start="),
        OsStr::new("auto"),
        OsStr::new("obj="),
        OsStr::new("LocalSystem"),
        OsStr::new("DisplayName="),
        OsStr::new("Hamster Wheel"),
    ])?;
    println!("Installed {NAME}. Run service start to start it now.");
    println!(
        "Protect the executable, DLL directory and configuration against writes by untrusted users."
    );
    Ok(())
}

pub(super) fn manage(action: &str) -> Result<()> {
    if matches!(action, "start" | "stop" | "status") {
        query_state()?;
    }
    match action {
        "status" => {
            let status = Command::new("sc.exe").args(["query", NAME]).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(Error::Backend(format!("service query failed: {status}")))
            }
        }
        "uninstall" => {
            let state = query_state()?;
            if state != SERVICE_STOPPED {
                return Err(Error::Backend(
                    "stop the service before uninstalling".into(),
                ));
            }
            sc(&[OsStr::new("delete"), OsStr::new(NAME)])
        }
        "start" | "stop" => sc(&[OsStr::new(action), OsStr::new(NAME)]),
        _ => Err(Error::Config("unknown service action".into())),
    }
}

fn query_state() -> Result<u32> {
    // SCM handles require CloseServiceHandle, not CloseHandle.
    let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let service = unsafe { OpenServiceW(manager, wide(NAME).as_ptr(), SERVICE_QUERY_STATUS) };
    let error = std::io::Error::last_os_error();
    unsafe {
        CloseServiceHandle(manager);
    }
    if service.is_null() {
        if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            return Err(Error::Backend(format!(
                "{NAME} service is not installed; run wheel service install first (use --config <PATH> to select a configuration file)"
            )));
        }
        return Err(error.into());
    }
    let mut status = SERVICE_STATUS::default();
    let ok = unsafe { QueryServiceStatus(service, &mut status) };
    let error = std::io::Error::last_os_error();
    unsafe {
        CloseServiceHandle(service);
    }
    if ok == 0 {
        return Err(error.into());
    }
    Ok(status.dwCurrentState)
}

pub(super) fn host(config: &Path) -> Result<()> {
    CONFIG
        .set(config.to_owned())
        .map_err(|_| Error::Backend("SCM already initialized".into()))?;
    let mut name = wide(NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

unsafe extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            STOP.store(true, Ordering::Release);
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 120, // ERROR_CALL_NOT_IMPLEMENTED
    }
}

fn report(handle: SERVICE_STATUS_HANDLE, state: u32, exit: u32) -> Result<()> {
    let pending = matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING);
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit,
        dwCheckPoint: u32::from(pending),
        dwWaitHint: if pending { 15000 } else { 0 },
        ..Default::default()
    };
    if unsafe { SetServiceStatus(handle, &status) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(wide(NAME).as_ptr(), Some(control), null()) };
    if handle.is_null() {
        return;
    }
    let result = std::panic::catch_unwind(|| broker(handle));
    let exit = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => {
            if let Some(config) = CONFIG.get()
                && let Ok(mut file) = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log_path(config, ".service.log"))
            {
                log(&mut file, format_args!("SCM broker failed: {error}"));
            }
            1064 // ERROR_EXCEPTION_IN_SERVICE
        }
        Err(_) => 1064,
    };
    let _ = report(handle, SERVICE_STOPPED, exit);
}

fn log_path(config: &Path, suffix: &str) -> PathBuf {
    let mut path = config.as_os_str().to_os_string();
    path.push(suffix);
    PathBuf::from(path)
}

fn log(file: &mut File, message: impl std::fmt::Display) {
    let _ = writeln!(file, "{:?} {message}", std::time::SystemTime::now());
}

fn broker(handle: SERVICE_STATUS_HANDLE) -> Result<()> {
    report(handle, SERVICE_START_PENDING, 0)?;
    let config = CONFIG
        .get()
        .ok_or_else(|| Error::Backend("missing service config".into()))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(config, ".service.log"))?;
    Config::load(config)?.validate()?;
    report(handle, SERVICE_RUNNING, 0)?;
    log(
        &mut file,
        "SCM broker running; waiting for a console session",
    );
    let mut child: Option<DesktopProcess> = None;
    while !STOP.load(Ordering::Acquire) {
        let session = unsafe { WTSGetActiveConsoleSessionId() };
        if let Some(process) = child.as_ref() {
            let wait = unsafe { WaitForSingleObject(process.process.as_raw_handle(), 0) };
            if process.session != session || wait != WAIT_TIMEOUT {
                log(&mut file, "desktop agent exited or console session changed");
                if let Some(process) = child.take() {
                    drop(process);
                }
            }
        }
        if child.is_none() && session != u32::MAX {
            match DesktopProcess::start(session, config) {
                Ok(process) => {
                    log(
                        &mut file,
                        format_args!("desktop agent started in session {session}"),
                    );
                    child = Some(process);
                }
                Err(error) => log(
                    &mut file,
                    format_args!("desktop agent start failed: {error}"),
                ),
            }
        }
        // Bounded backoff also prevents crashes/missing DLLs from creating a tight respawn loop.
        for _ in 0..20 {
            if STOP.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    report(handle, SERVICE_STOP_PENDING, 0)?;
    if let Some(process) = child {
        drop(process);
    }
    log(&mut file, "SCM broker stopped");
    Ok(())
}

struct DesktopProcess {
    session: u32,
    process: OwnedHandle,
    stop_event: OwnedHandle,
    _job: OwnedHandle,
}

impl DesktopProcess {
    fn start(session: u32, config: &Path) -> Result<Self> {
        if !crate::backend::windows::desktop::local_system()? {
            return Err(Error::Unsupported(
                "SCM broker must run as LocalSystem to start a secure desktop daemon".into(),
            ));
        }
        // Duplicate our own SYSTEM token, never a token from another process.
        let mut token = null_mut();
        if unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_PRIVILEGES,
                &mut token,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut privilege = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES::default()],
        };
        if unsafe { LookupPrivilegeValueW(null(), SE_TCB_NAME, &mut privilege.Privileges[0].Luid) }
            == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        privilege.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if unsafe {
            AdjustTokenPrivileges(
                token.as_raw_handle(),
                0,
                &privilege,
                0,
                null_mut(),
                null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        if unsafe { GetLastError() } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut primary = null_mut();
        if unsafe {
            DuplicateTokenEx(
                token.as_raw_handle(),
                TOKEN_ALL_ACCESS,
                null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut primary,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(primary) };
        if unsafe {
            SetTokenInformation(
                token.as_raw_handle(),
                TokenSessionId,
                &session as *const _ as *const c_void,
                std::mem::size_of_val(&session) as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut actual_session = u32::MAX;
        let mut returned = 0;
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenSessionId,
                &mut actual_session as *mut _ as *mut c_void,
                std::mem::size_of_val(&actual_session) as u32,
                &mut returned,
            )
        } == 0
            || actual_session != session
        {
            return Err(Error::Backend(
                "SYSTEM daemon token has incorrect session".into(),
            ));
        }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random)
            .map_err(|_| Error::Backend("could not create shutdown event name".into()))?;
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("Global\\HamsterWheelStop-{suffix}");
        // Interactive users may wait, but only SYSTEM may signal/change the event.
        let mut descriptor = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide("D:P(A;;GA;;;SY)(A;;0x00100000;;;IU)").as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let event = unsafe { CreateEventW(&attributes, 1, 0, wide(&name).as_ptr()) };
        let error = unsafe { GetLastError() };
        unsafe {
            LocalFree(descriptor);
        }
        if event.is_null() {
            return Err(std::io::Error::from_raw_os_error(error as i32).into());
        }
        let stop_event = unsafe { OwnedHandle::from_raw_handle(event) };
        if error == ERROR_ALREADY_EXISTS {
            return Err(Error::Backend("shutdown event already exists".into()));
        }
        let exe = std::env::current_exe()?;
        let mut line = command_line(&[
            exe.as_os_str(),
            OsStr::new("service"),
            OsStr::new("agent"),
            OsStr::new("--config"),
            config.as_os_str(),
            OsStr::new("--stop-event"),
            OsStr::new(&name),
        ]);
        // Closing the broker's job also kills its agent after a broker crash.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const c_void,
                std::mem::size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut environment = null_mut();
        if unsafe { CreateEnvironmentBlock(&mut environment, token.as_raw_handle(), 0) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut desktop = wide("winsta0\\default");
        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let directory = wide(
            exe.parent()
                .ok_or_else(|| Error::Backend("missing executable directory".into()))?,
        );
        let ok = unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                wide(&exe).as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                environment,
                directory.as_ptr(),
                &startup,
                &mut info,
            )
        };
        let error = std::io::Error::last_os_error();
        unsafe {
            DestroyEnvironmentBlock(environment);
        }
        if ok == 0 {
            return Err(error.into());
        }
        let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
            let error = std::io::Error::last_os_error();
            unsafe {
                TerminateProcess(process.as_raw_handle(), 1);
            }
            return Err(error.into());
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self {
            session,
            process,
            stop_event,
            _job: job,
        })
    }
}

impl Drop for DesktopProcess {
    fn drop(&mut self) {
        unsafe {
            SetEvent(self.stop_event.as_raw_handle());
            if WaitForSingleObject(self.process.as_raw_handle(), 10000) != WAIT_OBJECT_0 {
                TerminateProcess(self.process.as_raw_handle(), 1);
                WaitForSingleObject(self.process.as_raw_handle(), 2000);
            }
        }
    }
}

pub(super) fn agent(config: &Path, event_name: &str) -> Result<()> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(config, ".agent.log"))?;
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing::level_filters::LevelFilter::INFO.into())
                .from_env()
                .map_err(|_| Error::Config("invalid RUST_LOG filter".into()))?,
        )
        .with_writer(std::sync::Mutex::new(file))
        .init();
    let event = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide(event_name).as_ptr()) };
    if event.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let event = unsafe { OwnedHandle::from_raw_handle(event) };
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("service-stop".into())
        .spawn(move || {
            // Closing also on wait failure prevents the agent outliving a broken stop channel.
            unsafe {
                WaitForSingleObject(event.as_raw_handle(), INFINITE);
            }
            tx.close();
        })?;
    let config_value = Config::load(config)?;
    compio::runtime::Runtime::new()?.block_on(crate::daemon::run_with_shutdown(config_value, rx))
}

use std::os::windows::ffi::OsStringExt;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_arguments_preserve_spaces_quotes_and_trailing_backslash() {
        let line = command_line(&[
            OsStr::new("C:\\Program Files\\wheel.exe"),
            OsStr::new("a\"b\\"),
            OsStr::new(""),
        ]);
        assert_eq!(
            String::from_utf16(&line[..line.len() - 1]).unwrap(),
            "\"C:\\Program Files\\wheel.exe\" \"a\\\"b\\\\\" \"\""
        );
    }
}
