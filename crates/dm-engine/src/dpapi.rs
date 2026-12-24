//! Encrypts credentials for the current user (DPAPI, or a key in the keychain of macOS).
use crate::util::{hex, unhex};
use dm_api::{Credentials, EngineError, Secret, SiteCookies};
use serde::{de::DeserializeOwned, Serialize};

#[cfg_attr(windows, path = "dpapi_windows.rs")]
#[cfg_attr(target_os = "macos", path = "mac/secrets.rs")]
mod sys;
use sys::call;

pub fn seal(c: &Credentials) -> Result<String, EngineError> {
    seal_json(&(&c.user, &c.password.0))
}

pub fn open(sealed: &str) -> Option<Credentials> {
    open_json(sealed).map(|(user, password)| Credentials {
        user,
        password: Secret(password),
    })
}

pub fn seal_cookies(c: &[SiteCookies]) -> Result<String, EngineError> {
    let v: Vec<_> = c.iter().map(|c| (&c.url, &c.header.0)).collect();
    seal_json(&v)
}

pub fn open_cookies(sealed: &str) -> Option<Vec<SiteCookies>> {
    let v: Vec<(String, String)> = open_json(sealed)?;
    let make = |(url, header)| SiteCookies {
        url,
        header: Secret(header),
    };
    Some(v.into_iter().map(make).collect())
}

pub fn seal_json(v: &impl Serialize) -> Result<String, EngineError> {
    let mut plain = serde_json::to_vec(v)
        .map_err(|_| EngineError::Io("could not encode credentials".into()))?;
    let out = call(&plain, true);
    plain.fill(0);
    Ok(hex(&out?))
}

pub fn open_json<T: DeserializeOwned>(sealed: &str) -> Option<T> {
    let mut plain = call(&unhex(sealed)?, false).ok()?;
    let r = serde_json::from_slice(&plain).ok();
    plain.fill(0);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let c = Credentials {
            user: "ann".into(),
            password: Secret("s3cret-é".into()),
        };
        let s = seal(&c).unwrap();
        assert!(!s.contains(&hex(b"s3cret")));
        assert_eq!(open(&s), Some(c));
        assert_eq!(open("00ff"), None);
        assert_eq!(open("nope"), None);
        assert_eq!(open(""), None);
    }
}
