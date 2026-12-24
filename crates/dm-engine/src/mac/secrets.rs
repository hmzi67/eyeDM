//! What DPAPI does on Windows: a random key in the user's login keychain, and
//! ChaCha20-Poly1305 with it.
use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
use dm_api::EngineError;
use security_framework::random::SecRandom;
use std::sync::OnceLock;

const NONCE: usize = 12;

fn random<const N: usize>() -> Option<[u8; N]> {
    let mut b = [0; N];
    SecRandom::default().copy_bytes(&mut b).ok()?;
    Some(b)
}

/// Tests must not stop at a question of the keychain, and builds for development change their
/// signature each time, so these have a fixed key.
#[cfg(debug_assertions)]
fn load() -> Option<[u8; 32]> {
    Some(*b"eyedm: only for all debug builds")
}

#[cfg(not(debug_assertions))]
fn load() -> Option<[u8; 32]> {
    use security_framework::passwords::{get_generic_password, set_generic_password};
    const NOT_FOUND: i32 = -25300;
    const ACCOUNT: &str = "Saved logins";
    // The second is what the app was called before.
    for name in ["EyeDM", "Tidepull"] {
        match get_generic_password(name, ACCOUNT) {
            Ok(k) => {
                let k: [u8; 32] = k.try_into().ok()?;
                if name != "EyeDM" {
                    // If this fails, the old one is still there the next time.
                    let _ = set_generic_password("EyeDM", ACCOUNT, &k);
                }
                return Some(k);
            }
            Err(e) if e.code() == NOT_FOUND => {}
            Err(_) => return None,
        }
    }
    // Only now: a new key would make everything saved before unreadable.
    let k = random()?;
    set_generic_password("EyeDM", ACCOUNT, &k).ok()?;
    Some(k)
}

/// Asked for once, also if the answer was no: each time may show a question to the user.
fn cipher() -> Option<ChaCha20Poly1305> {
    static KEY: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    let key = KEY.get_or_init(load).as_ref()?;
    Some(ChaCha20Poly1305::new(key.into()))
}

pub fn call(data: &[u8], protect: bool) -> Result<Vec<u8>, EngineError> {
    let go = || {
        if protect {
            let nonce: [u8; NONCE] = random()?;
            let sealed = cipher()?.encrypt(&Nonce::from(nonce), data).ok()?;
            Some([&nonce[..], &sealed].concat())
        } else {
            let (nonce, sealed) = data.split_first_chunk::<NONCE>()?;
            cipher()?.decrypt(&Nonce::from(*nonce), sealed).ok()
        }
    };
    go().ok_or(EngineError::Io("could not protect credentials".into()))
}
