//! The catalog check and the trust store.
//!
//! [`catalog`] verifies a catalog's own Authenticode signature with `WinVerifyTrust`, with no user interface, and
//! reads the signer's certificate from the provider data. [`add_trust`] adds that one encoded certificate, with no
//! chain and no key, as a new entry, and only when the file is the pinned catalog, its signature is valid on this
//! machine and its signer is the pinned thumbprint. [`remove_trust`] removes the entry with one thumbprint. Both look
//! the thumbprint up first, reading only (#1712): one already there is `Exists`, one already gone is done.
//! LocalMachine `TrustedPublisher` is the only store this module opens, for writing in those two alone; Root is
//! never opened. Each failure is a named [`SystemError`], as `spec/win32-contract.md` lists them.

use std::fs::OpenOptions;
use std::io::{Read, Seek};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::slice;

use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Security::WinTrust::*;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::core::{Error, HRESULT, PCWSTR, w};

use crate::openh264::sha256_hex;
use crate::system::{Catalog, SysResult, SystemError, TrustEntry};
use crate::vdd::{CAT, SIGNER_THUMBPRINT};

/// The one store this module opens, in LocalMachine.
const STORE: PCWSTR = w!("TrustedPublisher");

#[rustfmt::skip]
macro_rules! named { ($($code:ident),*) => { [$(($code, stringify!($code))),*] }; }
/// The `WinVerifyTrust` statuses reported by name (a refusal's detail names the status).
#[rustfmt::skip]
const STATUSES: [(HRESULT, &str); 12] = named![
    TRUST_E_NOSIGNATURE, TRUST_E_SUBJECT_FORM_UNKNOWN, TRUST_E_PROVIDER_UNKNOWN, TRUST_E_ACTION_UNKNOWN,
    TRUST_E_SUBJECT_NOT_TRUSTED, TRUST_E_EXPLICIT_DISTRUST, TRUST_E_BAD_DIGEST, CRYPT_E_SECURITY_SETTINGS,
    CERT_E_EXPIRED, CERT_E_UNTRUSTEDROOT, CERT_E_CHAINING, CERT_E_REVOKED
];

/// `TrustedPublisher`, open; closed on drop.
struct Store(HCERTSTORE);
impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful `CertOpenStore` and is closed once, here.
        let _ = unsafe { CertCloseStore(Some(self.0), 0) };
    }
}

#[rustfmt::skip]
fn failed(call: &str, e: &Error) -> SystemError {
    let what = if e.code() == E_ACCESSDENIED { "access denied: run elevated" } else { "error" };
    SystemError(format!("{call}: {what} ({:#010X})", e.code().0))
}

/// A `WinVerifyTrust` result: valid for 0 alone, else its name (or "error") and its code.
#[rustfmt::skip]
fn status(code: i32) -> Result<(), String> {
    if code == 0 { return Ok(()); }
    let known = STATUSES.iter().find(|(known, _)| known.0 == code);
    Err(format!("{} ({code:#010X})", known.map_or("error", |k| k.1)))
}

/// A thumbprint's 20 bytes; anything but 40 upper-case hex digits (the manifest's form) is refused.
#[rustfmt::skip]
fn parse(thumbprint: &str) -> SysResult<[u8; 20]> {
    let digits = thumbprint.as_bytes();
    if digits.len() != 40 || !digits.iter().all(|d| matches!(d, b'0'..=b'9' | b'A'..=b'F')) {
        return Err(SystemError(format!("{thumbprint}: not a thumbprint (40 upper-case hex digits)")));
    }
    let nibble = |d: u8| if d.is_ascii_digit() { d - b'0' } else { d - b'A' + 10 };
    Ok(std::array::from_fn(|i| nibble(digits[2 * i]) << 4 | nibble(digits[2 * i + 1])))
}

/// A certificate's thumbprint: the SHA-1 of its encoded bytes, as 40 upper-case hex digits.
fn thumbprint_of(encoded: &[u8]) -> SysResult<String> {
    let (mut hash, mut len) = ([0u8; 20], 20u32);
    let out = Some(hash.as_mut_ptr());
    // SAFETY: `encoded` is a live slice the wrapper passes with its length; `out` is the live `hash`, of `len` bytes,
    // and `len` a live local the call updates; no provider handle, so the default one hashes.
    unsafe { CryptHashCertificate(None, CALG_SHA1, 0, encoded, out, &mut len) }
        .map_err(|e| failed("CryptHashCertificate", &e))?;
    Ok(hash.iter().map(|byte| format!("{byte:02X}")).collect())
}

/// Hashes and verifies `path` through one handle, opened so that nothing can write, rename or delete the file
/// meanwhile, so the bytes hashed are the bytes verified. Returns their SHA-256, `WinVerifyTrust`'s result and the
/// signer's encoded certificate. The verification's state data is closed before anything returns.
#[rustfmt::skip]
fn verify(path: &str) -> SysResult<(String, i32, Option<Vec<u8>>)> {
    let io = |what: &str, e: std::io::Error| SystemError(format!("{what} {path}: {e}"));
    let open = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(path);
    let (mut file, mut bytes) = (open.map_err(|e| io("open", e))?, Vec::new());
    file.read_to_end(&mut bytes).and_then(|_| file.rewind()).map_err(|e| io("read", e))?;
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut info = WINTRUST_FILE_INFO { cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()), hFile: HANDLE(file.as_raw_handle()), ..Default::default() };
    let mut data = WINTRUST_DATA { cbStruct: size_of::<WINTRUST_DATA>() as u32, dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE, dwUnionChoice: WTD_CHOICE_FILE, dwStateAction: WTD_STATEACTION_VERIFY,
        Anonymous: WINTRUST_DATA_0 { pFile: &raw mut info }, ..Default::default() };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let (window, action, data) = (HWND(INVALID_HANDLE_VALUE.0), &raw mut action, &raw mut data);
    // SAFETY: `data` points at the live WINTRUST_DATA, which names the live `info`, which names the NUL-terminated
    // path and the open file; `action` points at a live GUID; all outlive both calls, and no window is given. The
    // verify's state data is read only before its close, and nothing between the two calls can return early.
    let (status, signer) = unsafe {
        let status = WinVerifyTrust(window, action, data.cast());
        let signer = signer_of((*data).hWVTStateData);
        (*data).dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(window, action, data.cast());
        (status, signer)
    };
    Ok((sha256_hex(&bytes), status, signer))
}

/// The signer's own certificate in a verification's state data, its encoded bytes copied out; `None` without one.
///
/// # Safety
/// `state` is the `hWVTStateData` that a `WTD_STATEACTION_VERIFY` call left, not yet closed, or null.
#[rustfmt::skip]
unsafe fn signer_of(state: HANDLE) -> Option<Vec<u8>> {
    if state.is_invalid() { return None; }
    // SAFETY: the state data is live (the contract), so the provider data, its first signer and that signer's first
    // certificate, the signer's own, stay valid until the close; each pointer is checked for null before its use,
    // and the context's encoded bytes are copied here.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() { return None; }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() { return None; }
        let cert = WTHelperGetProvCertFromChain(signer, 0);
        if cert.is_null() || (*cert).pCert.is_null() || (*(*cert).pCert).pbCertEncoded.is_null() { return None; }
        let context = &*(*cert).pCert;
        Some(slice::from_raw_parts(context.pbCertEncoded, context.cbCertEncoded as usize).to_vec())
    }
}

/// The catalog's signature as this machine verifies it, and its signer's thumbprint.
#[rustfmt::skip]
pub fn catalog(path: &str) -> SysResult<Catalog> {
    let (_, code, signer) = verify(path)?;
    Ok(Catalog { status: status(code), signer_thumbprint: signer.as_deref().map(thumbprint_of).transpose()? })
}

/// The one certificate [`add_trust`] may add, encoded: the signer of `catalog`, only when the thumbprint asked for is
/// the pin, the file is the pinned catalog (SHA-256), its signature is valid here and the signer's thumbprint, hashed
/// again from the bytes to add, is the pin.
#[rustfmt::skip]
fn pinned_signer(catalog: &str, asked: &str) -> SysResult<Vec<u8>> {
    let refuse = |why: String| Err(SystemError(format!("add trust: {why}")));
    if asked != SIGNER_THUMBPRINT { return refuse(format!("{asked} isn't the pinned signer {SIGNER_THUMBPRINT}")); }
    let (sha256, code, signer) = verify(catalog)?;
    if sha256 != CAT.sha256 { return refuse(format!("{catalog} isn't the pinned catalog: its SHA-256 is {sha256}")); }
    if let Err(name) = status(code) { return refuse(format!("{catalog}'s signature isn't valid: {name}")); }
    let Some(encoded) = signer else { return refuse(format!("{catalog}'s signature has no signer")) };
    let signer = thumbprint_of(&encoded)?;
    if signer != SIGNER_THUMBPRINT { return refuse(format!("{catalog}: signer {signer}, not {SIGNER_THUMBPRINT}")); }
    Ok(encoded)
}

/// Opens LocalMachine `TrustedPublisher`, read-only unless `write`.
#[rustfmt::skip]
fn open(write: bool) -> SysResult<Store> {
    let mode = if write { 0 } else { CERT_STORE_READONLY_FLAG.0 };
    let flags = CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_LOCAL_MACHINE | mode);
    let (provider, name) = (CERT_STORE_PROV_SYSTEM_W, Some(STORE.as_ptr().cast()));
    // SAFETY: the system provider's parameter is a NUL-terminated UTF-16 store name, a static here; no encoding type
    // or provider handle applies to it.
    let opened = unsafe { CertOpenStore(provider, CERT_QUERY_ENCODING_TYPE(0), None, flags, name) };
    opened.map(Store).map_err(|e| failed("CertOpenStore(TrustedPublisher)", &e))
}

/// The store's entry with that SHA-1 hash, null when it has none. The caller frees or deletes a context it gets.
#[rustfmt::skip]
fn find(store: &Store, mut hash: [u8; 20]) -> SysResult<*const CERT_CONTEXT> {
    let blob = CRYPT_INTEGER_BLOB { cbData: 20, pbData: hash.as_mut_ptr() };
    let (by, para) = (CERT_FIND_SHA1_HASH, Some((&raw const blob).cast()));
    // SAFETY: the store is open; `blob` is live and names the 20 live bytes of `hash`; no earlier context is passed.
    let found = unsafe { CertFindCertificateInStore(store.0, X509_ASN_ENCODING, 0, by, para, None) };
    if found.is_null() {
        let error = Error::from_thread();
        if error.code() != CRYPT_E_NOT_FOUND { return Err(failed("CertFindCertificateInStore", &error)); }
    }
    Ok(found)
}

/// Whether LocalMachine `TrustedPublisher` holds a certificate with that thumbprint; reads only.
pub fn trusted(thumbprint: &str) -> SysResult<bool> {
    let (hash, store) = (parse(thumbprint)?, open(false)?);
    let found = find(&store, hash)?;
    if !found.is_null() {
        // SAFETY: the find returned this context, which is ours to free once, here.
        let _ = unsafe { CertFreeCertificateContext(Some(found)) };
    }
    Ok(!found.is_null())
}

/// Adds the pinned catalog's signer certificate alone to LocalMachine `TrustedPublisher` as a new entry.
/// The thumbprint is looked up before any step that can fail: one the store holds already is `Exists`, with nothing
/// changed, so an error after that look-up means the store doesn't hold it and nothing was added (#1712).
#[rustfmt::skip]
pub fn add_trust(catalog: &str, thumbprint: &str) -> SysResult<TrustEntry> {
    if trusted(thumbprint)? { return Ok(TrustEntry::Exists); }
    let encoded = pinned_signer(catalog, thumbprint)?;
    let (store, how) = (open(true)?, CERT_STORE_ADD_NEW);
    // SAFETY: the store is open; `encoded` is a live slice the wrapper passes with its length; no context is asked
    // back, so there is none to free.
    match unsafe { CertAddEncodedCertificateToStore(Some(store.0), X509_ASN_ENCODING, &encoded, how, None) } {
        Ok(()) => Ok(TrustEntry::Added),
        Err(e) if e.code() == CRYPT_E_EXISTS => Ok(TrustEntry::Exists),
        Err(e) => Err(failed("CertAddEncodedCertificateToStore", &e)),
    }
}

/// Removes from LocalMachine `TrustedPublisher` the entry whose thumbprint is the one given, and no other. An entry
/// already gone is done (#1712): a read-only look-up finds that out, and nothing is opened for writing.
#[rustfmt::skip]
pub fn remove_trust(thumbprint: &str) -> SysResult<()> {
    if !trusted(thumbprint)? { return Ok(()); }
    let (hash, store) = (parse(thumbprint)?, open(true)?);
    let found = find(&store, hash)?;
    if found.is_null() { return Ok(()); }
    // SAFETY: `found` is a live context from the find; its encoded bytes stay valid until it is freed, below.
    let bytes = unsafe { slice::from_raw_parts((*found).pbCertEncoded, (*found).cbCertEncoded as usize) };
    if thumbprint_of(bytes).as_deref() != Ok(thumbprint) {
        // SAFETY: the context is ours to free once, here; it is not deleted.
        let _ = unsafe { CertFreeCertificateContext(Some(found)) };
        return Err(SystemError(format!("remove trust: the entry found isn't {thumbprint}")));
    }
    // SAFETY: the call deletes the entry and always frees the context, on a failure too, so it isn't freed again.
    unsafe { CertDeleteCertificateFromStore(found) }.map_err(|e| failed("CertDeleteCertificateFromStore", &e))
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    /// A thumbprint in the manifest's form that no test machine's store holds.
    const NOBODY: &str = "0123456789ABCDEF0123456789ABCDEF01234567";
    fn refused(it: SysResult<Vec<u8>>, why: &str) { assert!(it.as_ref().is_err_and(|e| e.0.contains(why)), "{it:?}") }

    #[test]
    fn statuses_are_named_and_a_thumbprint_is_40_upper_case_hex_digits() {
        assert_eq!(status(0), Ok(()));
        let name = |code: HRESULT| status(code.0).unwrap_err();
        assert_eq!(name(TRUST_E_NOSIGNATURE), "TRUST_E_NOSIGNATURE (0x800B0100)");
        assert_eq!(name(CERT_E_UNTRUSTEDROOT), "CERT_E_UNTRUSTEDROOT (0x800B0109)");
        assert_eq!(name(HRESULT(-1)), "error (0xFFFFFFFF)");
        assert_eq!(parse(SIGNER_THUMBPRINT).map(|hash| (hash[0], hash[19])), Ok((0x3C, 0x76)));
        for bad in ["", &SIGNER_THUMBPRINT.to_lowercase(), &SIGNER_THUMBPRINT[1..], &format!("+{}", &NOBODY[1..])] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        // The SHA-1 of "abc" (FIPS 180's first example): a thumbprint is the encoded bytes' SHA-1.
        assert_eq!(thumbprint_of(b"abc").as_deref(), Ok("A9993E364706816ABA3E25717850C26C9CD0D89D"));
    }

    #[test]
    fn an_unsigned_files_status_isnt_valid_and_it_is_never_the_certificates_source() {
        let dir = std::env::temp_dir().join(format!("jdv-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unsigned.cat");
        std::fs::write(&path, b"not a catalog").unwrap();
        let text = path.to_str().unwrap();
        let (got, pinned) = (catalog(text), pinned_signer(text, SIGNER_THUMBPRINT));
        // #1712 (a): `add_trust` answers `Exists` for a thumbprint the store holds, before it reads the file, and an
        // error only for one the store doesn't hold. This file is never the pinned catalog, so nothing can be added.
        let adds = [SIGNER_THUMBPRINT, NOBODY].map(|asked| (add_trust(text, asked).ok(), trusted(asked)));
        std::fs::remove_dir_all(&dir).unwrap();
        for (added, held) in adds { assert_eq!(added, held.unwrap().then_some(TrustEntry::Exists)); }
        assert!(matches!(got, Ok(Catalog { status: Err(_), signer_thumbprint: None })), "{got:?}");
        refused(pinned, "isn't the pinned catalog");
        // A thumbprint other than the pin is refused before the file is opened: it is gone by now.
        refused(pinned_signer(text, NOBODY), "isn't the pinned signer");
    }

    #[test]
    fn a_random_thumbprint_isnt_trusted_and_its_removal_is_done_with_no_change() {
        assert_eq!(trusted(NOBODY), Ok(false));
        assert!(trusted("not a thumbprint").is_err());
        // #1712 (b): already gone is `Ok`. `remove_trust` looks it up read-only too, and opens to write only if found.
        assert_eq!(remove_trust(NOBODY), Ok(()));
    }

    /// Windows' own catalogs: one verifies and names its signer, and it still isn't the certificate's source.
    #[test]
    fn a_system_catalog_is_valid_with_a_signer_and_is_not_the_pinned_catalog() {
        let root = std::env::var("SystemRoot").unwrap();
        let dir = format!(r"{root}\System32\CatRoot\{{F750E6C3-38EE-11D1-85E5-00C04FC295EE}}");
        let paths = std::fs::read_dir(dir).unwrap().flatten().take(20);
        let mut checked = paths.filter_map(|entry| entry.path().to_str().map(|path| (catalog(path), path.to_owned())));
        let (got, path) = checked.find(|(got, _)| got.as_ref().is_ok_and(|c| c.status.is_ok())).unwrap();
        assert!(parse(&got.unwrap().signer_thumbprint.unwrap()).is_ok());
        refused(pinned_signer(&path, SIGNER_THUMBPRINT), "isn't the pinned catalog");
    }
}
