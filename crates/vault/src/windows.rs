//! Windows DPAPI protector. All unsafe code stays in this module.

use super::{Protector, VaultError};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

pub(super) struct WindowsProtector;

fn input_blob(bytes: &[u8], error: VaultError) -> Result<CRYPT_INTEGER_BLOB, VaultError> {
    let length = u32::try_from(bytes.len()).map_err(|_| error)?;
    Ok(CRYPT_INTEGER_BLOB {
        cbData: length,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Windows could not try: no memory or resources, or its protection service
/// did not answer. The data may be fine, so nobody should offer to delete it.
fn is_temporary(error: &std::io::Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_NO_SYSTEM_RESOURCES, ERROR_NOT_ENOUGH_MEMORY, ERROR_OUTOFMEMORY,
    };
    const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
    const RPC_S_SERVER_TOO_BUSY: u32 = 1723;
    const RPC_S_CALL_FAILED: u32 = 1726;
    let temporary = [
        ERROR_NOT_ENOUGH_MEMORY,
        ERROR_OUTOFMEMORY,
        ERROR_NO_SYSTEM_RESOURCES,
        RPC_S_SERVER_UNAVAILABLE,
        RPC_S_SERVER_TOO_BUSY,
        RPC_S_CALL_FAILED,
    ];
    error
        .raw_os_error()
        .is_some_and(|code| temporary.contains(&code.cast_unsigned()))
}

fn take_and_zero(blob: &mut CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let data = if blob.pbData.is_null() || blob.cbData == 0 {
        Vec::new()
    } else {
        // SAFETY: DPAPI returned a buffer of cbData bytes owned by LocalAlloc.
        unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec() }
    };
    if !blob.pbData.is_null() {
        // SAFETY: zero and release the LocalAlloc buffer returned by DPAPI.
        unsafe {
            std::ptr::write_bytes(blob.pbData, 0, blob.cbData as usize);
            LocalFree(blob.pbData.cast());
        }
        blob.pbData = std::ptr::null_mut();
        blob.cbData = 0;
    }
    data
}

impl Protector for WindowsProtector {
    fn protect(&self, plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        let input = input_blob(plaintext, VaultError::Protect)?;
        let entropy_blob = if entropy.is_empty() {
            None
        } else {
            Some(input_blob(entropy, VaultError::Protect)?)
        };
        let entropy_ptr = entropy_blob
            .as_ref()
            .map_or(std::ptr::null(), |blob| blob as *const CRYPT_INTEGER_BLOB);
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: all pointers are valid for the call; output is freed below.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                entropy_ptr,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(VaultError::Protect);
        }
        Ok(take_and_zero(&mut output))
    }

    fn unprotect(&self, protected: &[u8], entropy: &[u8]) -> Result<Vec<u8>, VaultError> {
        let input = input_blob(protected, VaultError::Unreadable)?;
        let entropy_blob = if entropy.is_empty() {
            None
        } else {
            Some(input_blob(entropy, VaultError::Unreadable)?)
        };
        let entropy_ptr = entropy_blob
            .as_ref()
            .map_or(std::ptr::null(), |blob| blob as *const CRYPT_INTEGER_BLOB);
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: all pointers are valid for the call; output is freed below.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                entropy_ptr,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            let error = std::io::Error::last_os_error();
            return Err(if is_temporary(&error) {
                VaultError::Io(error)
            } else {
                VaultError::Unreadable
            });
        }
        Ok(take_and_zero(&mut output))
    }
}
