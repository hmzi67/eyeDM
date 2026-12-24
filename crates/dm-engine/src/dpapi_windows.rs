use dm_api::EngineError;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// Copies a DPAPI output buffer, wipes it and frees it.
///
/// # Safety
/// `b` must be the output of a successful DPAPI call.
unsafe fn take(b: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let s = std::slice::from_raw_parts_mut(b.pbData, b.cbData as usize);
    let v = s.to_vec();
    s.fill(0);
    LocalFree(b.pbData as _);
    v
}

pub fn call(data: &[u8], protect: bool) -> Result<Vec<u8>, EngineError> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len())
            .map_err(|_| EngineError::InvalidInput("credentials too long".into()))?,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let null = std::ptr::null();
    // SAFETY: the input outlives the call and is not written to; `take` runs only on success.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null,
                null as _,
                null as _,
                null as _,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                null as _,
                null as _,
                null as _,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(EngineError::Io("could not protect credentials".into()));
        }
        Ok(take(out))
    }
}
