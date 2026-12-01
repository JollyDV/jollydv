//! The OS facts preflight reads.
//!
//! Whether the process token is elevated; the installation type and the build, both from the registry key
//! `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`, which no compatibility shim rewrites (`GetVersionExW`
//! reports 9200 to a program without a manifest); the Program Files and ProgramData known folders; and
//! `%SystemRoot%\SystemTemp`, the protected copy's parent. Not `GetTempPath2W`: it gives SYSTEM that directory
//! but `uninstall.ps1` runs as an elevated administrator, who gets their own `%TEMP%` (#1544).
//! Each failure is a named [`SystemError`] carrying the call and its code, as `spec/win32-contract.md` lists them.

use windows::Win32::Foundation::{ERROR_SUCCESS, GetLastError, HANDLE, MAX_PATH, WIN32_ERROR};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, Owned, PCWSTR, w};

use crate::system::{InstallationType, SysResult, SystemError};

/// The key holding the installation type and the build.
const VERSION_KEY: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");

#[rustfmt::skip]
fn failed(call: &str, code: u32) -> SystemError {
    let what = match code { 2 => "not found", 5 => "access denied", 234 => "the value is too long", _ => "error" };
    SystemError(format!("{call}: {what} ({code})"))
}

fn named(call: &str) -> impl Fn(windows::core::Error) -> SystemError + '_ {
    move |e| {
        let code = WIN32_ERROR::from_error(&e).map_or(e.code().0.cast_unsigned(), |c| c.0);
        failed(call, code)
    }
}

/// Whether the process token is elevated (`TokenElevation`).
pub fn is_elevated() -> SysResult<bool> {
    let mut token = HANDLE::default();
    // SAFETY: the current-process pseudo-handle needs no closing; `token` is a live local the call writes.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(named("OpenProcessToken"))?;
    // SAFETY: the call succeeded, so the token handle is ours to close once, on drop.
    let token = unsafe { Owned::new(token) };
    let mut elevation = TOKEN_ELEVATION::default();
    let (size, mut written) = (size_of::<TOKEN_ELEVATION>() as u32, 0u32);
    // SAFETY: the token is open with TOKEN_QUERY; the buffer is the live `elevation` of `size` bytes.
    unsafe {
        let info = Some((&raw mut elevation).cast());
        GetTokenInformation(*token, TokenElevation, info, size, &mut written)
    }
    .map_err(named("GetTokenInformation(TokenElevation)"))?;
    Ok(elevation.TokenIsElevated != 0)
}

/// A string value of the version key, read into a buffer of 256 UTF-16 units (each value is a few characters).
fn version_value(name: PCWSTR, call: &str) -> SysResult<String> {
    let mut buffer = [0u16; 256];
    let mut bytes = (buffer.len() * 2) as u32;
    let data = Some(buffer.as_mut_ptr().cast());
    // SAFETY: the key and value names are NUL-terminated literals; `data` is the live buffer of `bytes` bytes, and
    // `bytes` is a live local the call updates. RRF_RT_REG_SZ makes the call NUL-terminate the string.
    let got = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            VERSION_KEY,
            name,
            RRF_RT_REG_SZ,
            None,
            data,
            Some(&mut bytes),
        )
    };
    if got != ERROR_SUCCESS {
        return Err(failed(call, got.0));
    }
    let units = (bytes as usize / 2).min(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..units])
        .trim_end_matches('\0')
        .to_owned())
}

/// The installation type: `Server`, `Server Core` or `Client`.
pub fn installation_type() -> SysResult<InstallationType> {
    let call = "RegGetValueW(InstallationType)";
    let text = version_value(w!("InstallationType"), call)?;
    parse_installation_type(&text)
        .ok_or_else(|| SystemError(format!("{call}: an installation type not known: {text:?}")))
}

/// The build number (`CurrentBuildNumber`), for preflight's minimum, 26100.
pub fn build() -> SysResult<u32> {
    let call = "RegGetValueW(CurrentBuildNumber)";
    let text = version_value(w!("CurrentBuildNumber"), call)?;
    parse_build(&text).ok_or_else(|| SystemError(format!("{call}: not a build number: {text:?}")))
}

/// `%ProgramFiles%`, the install directory's parent.
pub fn program_files_dir() -> SysResult<String> {
    known_folder(&FOLDERID_ProgramFiles, "SHGetKnownFolderPath(ProgramFiles)")
}

/// `%ProgramData%`, the data directory's parent.
pub fn program_data_dir() -> SysResult<String> {
    known_folder(&FOLDERID_ProgramData, "SHGetKnownFolderPath(ProgramData)")
}

fn known_folder(id: &GUID, call: &str) -> SysResult<String> {
    // SAFETY: a GUID constant and no token. Microsoft says to free the path with CoTaskMemFree whether the call succeeds or not; the windows crate drops the pointer on failure (in practice NULL), so at worst one buffer leaks on a start that fails anyway.
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.map_err(named(call))?;
    // SAFETY: the call succeeded, so `path` is a NUL-terminated string it allocated, read once, then freed once.
    unsafe {
        let text = String::from_utf16_lossy(path.as_wide());
        CoTaskMemFree(Some(path.0.cast_const().cast()));
        Ok(text)
    }
}

/// `%SystemRoot%\SystemTemp`, the protected copy's parent.
pub fn system_temp_dir() -> SysResult<String> {
    Ok(format!(r"{}\SystemTemp", windows_dir()?))
}

/// `%SystemRoot%`: the system Windows directory (not a terminal server user's own), with no backslash at its end.
pub fn windows_dir() -> SysResult<String> {
    let mut buffer = [0u16; MAX_PATH as usize + 1];
    // SAFETY: the slice is live and writable; the wrapper passes its length.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if len == 0 || len > buffer.len() {
        // SAFETY: reads this thread's last-error value, which the failed call set.
        return Err(failed(
            "GetSystemWindowsDirectoryW",
            unsafe { GetLastError() }.0,
        ));
    }
    let windows = String::from_utf16_lossy(&buffer[..len]);
    Ok(windows.trim_end_matches('\\').to_owned())
}

fn parse_installation_type(text: &str) -> Option<InstallationType> {
    match text {
        "Server" => Some(InstallationType::Server),
        "Server Core" => Some(InstallationType::ServerCore),
        "Client" => Some(InstallationType::Client),
        _ => None,
    }
}

fn parse_build(text: &str) -> Option<u32> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{parse_build, parse_installation_type};
    use crate::system::InstallationType;

    #[test]
    fn the_installation_types_are_the_three_names() {
        assert_eq!(
            parse_installation_type("Server"),
            Some(InstallationType::Server)
        );
        assert_eq!(
            parse_installation_type("Server Core"),
            Some(InstallationType::ServerCore)
        );
        assert_eq!(
            parse_installation_type("Client"),
            Some(InstallationType::Client)
        );
        assert_eq!(parse_installation_type("Nano Server"), None);
        assert_eq!(parse_installation_type("server"), None);
    }

    #[test]
    fn a_build_is_digits_only() {
        assert_eq!(parse_build("26100"), Some(26_100));
        assert_eq!(parse_build("20348"), Some(20_348));
        for bad in ["", "+26100", "26100.1", " 26100", "99999999999"] {
            assert_eq!(parse_build(bad), None, "{bad:?}");
        }
    }
}
