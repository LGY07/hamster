//! Thread-owned input desktop bindings. Never changes the visible desktop.
use crate::{Error, Result};
use std::ptr;
use windows_sys::Win32::{
    Security::{
        GetTokenInformation, ImpersonateLoggedOnUser, IsWellKnownSid, RevertToSelf, TOKEN_QUERY,
        TOKEN_USER, TokenUser, WinLocalSystemSid,
    },
    System::{RemoteDesktop::ProcessIdToSessionId, StationsAndDesktops::*, Threading::*},
};

pub struct Desktop {
    handle: usize,
    name: [u16; 256],
    name_len: usize,
}
impl Desktop {
    pub fn input() -> Result<Self> {
        // SAFETY: Opens an owned handle; does not switch the user's desktop.
        let handle = unsafe {
            OpenInputDesktop(
                0,
                0,
                DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS | DESKTOP_CREATEWINDOW,
            )
        };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut desktop = Self {
            handle: handle as usize,
            name: [0; 256],
            name_len: 0,
        };
        let mut needed = 0;
        unsafe {
            GetUserObjectInformationW(handle, UOI_NAME, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 || needed as usize > std::mem::size_of_val(&desktop.name) {
            return Err(Error::Backend("invalid input desktop name".into()));
        }
        desktop.name_len = (needed as usize).div_ceil(2);
        // SAFETY: The UTF-16 allocation holds at least needed bytes.
        if unsafe {
            GetUserObjectInformationW(
                handle,
                UOI_NAME,
                desktop.name.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(desktop)
    }
    pub fn same(&self, other: &Self) -> bool {
        self.name[..self.name_len] == other.name[..other.name_len]
    }
    pub fn bind(&self) -> Result<()> {
        // SAFETY: Called on the owning worker after dropping desktop resources.
        if unsafe { SetThreadDesktop(self.handle as HDESK) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        tracing::info!(desktop = %String::from_utf16_lossy(&self.name[..self.name_len.saturating_sub(1)]), "worker bound to input desktop");
        Ok(())
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: This handle was opened by OpenInputDesktop. Workers retain the
        // active binding until rebinding; Windows retains its thread association.
        unsafe {
            CloseDesktop(self.handle as HDESK);
        }
    }
}

pub fn current_thread() -> usize {
    unsafe { GetThreadDesktop(GetCurrentThreadId()) as usize }
}

pub fn restore(handle: usize) {
    if handle != 0 && unsafe { SetThreadDesktop(handle as HDESK) } == 0 {
        tracing::warn!(error = %std::io::Error::last_os_error(), "could not restore worker desktop");
    }
}

pub fn local_system() -> Result<bool> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // Aligned storage for TOKEN_USER and its variable-length SID.
    let mut storage = [0usize; 64];
    let mut needed = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            storage.as_mut_ptr().cast(),
            std::mem::size_of_val(&storage) as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    Ok(unsafe { IsWellKnownSid(user.User.Sid, WinLocalSystemSid) } != 0)
}

pub fn session_id() -> Result<u32> {
    let mut session = 0;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(session)
}

/// Thread-only user impersonation for user-scoped audio endpoints. Capture and
/// input threads retain SYSTEM identity. No user credentials are collected.
pub struct ConsoleUser(std::marker::PhantomData<std::rc::Rc<()>>);
pub fn console_user() -> Result<Option<ConsoleUser>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    if !local_system()? {
        return Ok(None);
    }
    let mut token = ptr::null_mut();
    if unsafe { WTSQueryUserToken(session_id()?, &mut token) } == 0 {
        let error = std::io::Error::last_os_error();
        // No logged-in user yet: callers may use system endpoints or silence.
        if error.raw_os_error() == Some(1008) {
            return Ok(None);
        }
        return Err(error.into());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    if unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(Some(ConsoleUser(std::marker::PhantomData)))
}
impl Drop for ConsoleUser {
    fn drop(&mut self) {
        if unsafe { RevertToSelf() } == 0 {
            // Continuing after a failed revert would run later operations under
            // the wrong security context. Fail closed rather than silently do so.
            std::process::abort();
        }
    }
}
