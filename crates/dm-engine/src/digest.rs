//! Logins without sending the password: Digest (RFC 7616, and RFC 2617 for older servers).
use crate::headers::Offer;
use crate::state::site_key;
use crate::util::{hex, lock};
use dm_api::Credentials;
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use ureq::http::HeaderValue;
use url::Url;

/// How a site wants its login.
#[derive(Clone, Debug)]
pub enum Scheme {
    Basic,
    Digest(Arc<Challenge>),
}

/// A question that the login has to answer. The connections to a site share it and count their
/// requests together.
#[derive(Debug)]
pub struct Challenge {
    realm: Vec<u8>,
    nonce: Vec<u8>,
    opaque: Option<Vec<u8>>,
    /// As it is to be named in the answer, if the server named one.
    algorithm: Option<&'static str>,
    qop: bool,
    /// The login was right, only the nonce is too old.
    pub stale: bool,
    cnonce: String,
    used: AtomicU32,
}

impl Challenge {
    /// `None` if it asks for something that is not supported.
    fn new(o: &Offer) -> Option<Self> {
        let get = |k: &str| o.param(k).map(<[u8]>::to_vec);
        let algorithm = match get("algorithm") {
            None => None,
            Some(a) => {
                let all = ["MD5", "MD5-sess", "SHA-256", "SHA-256-sess"];
                let known = |x: &&str| a.eq_ignore_ascii_case(x.as_bytes());
                Some(all.into_iter().find(known)?)
            }
        };
        let qop = get("qop").filter(|q| !q.is_empty());
        if let Some(q) = &qop {
            let mut ways = q.split(|b| *b == b',').map(<[u8]>::trim_ascii);
            ways.find(|w| w.eq_ignore_ascii_case(b"auth"))?;
        }
        let c = Challenge {
            realm: get("realm")?,
            nonce: get("nonce")?,
            opaque: get("opaque"),
            algorithm,
            qop: qop.is_some(),
            stale: get("stale").is_some_and(|s| s.eq_ignore_ascii_case(b"true")),
            // Only has to be unknown to the server beforehand.
            cnonce: format!("{:016x}{:016x}", random(), random()),
            used: AtomicU32::new(0),
        };
        let sent_back = [Some(&c.realm), Some(&c.nonce), c.opaque.as_ref()];
        let clean = sent_back.into_iter().flatten().all(|v| no_control(v));
        // The old form has no place for the cnonce that "-sess" needs.
        (clean && (c.qop || !c.sess())).then_some(c)
    }

    fn sess(&self) -> bool {
        self.algorithm.is_some_and(|a| a.ends_with("-sess"))
    }

    fn sha(&self) -> bool {
        self.algorithm.is_some_and(|a| a.starts_with("SHA"))
    }

    fn hash(&self, parts: &[&[u8]]) -> String {
        let data = parts.join(&b':');
        match self.sha() {
            true => hex(&Sha256::digest(data)),
            false => hex(&md5(&data)),
        }
    }

    /// The Authorization header for one GET request. `uri` is what its request line says.
    pub fn answer(&self, c: &Credentials, uri: &str) -> Option<HeaderValue> {
        let n = self.used.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let (user, nc) = (c.user.as_bytes(), format!("{n:08x}"));
        let (nonce, cnonce) = (&*self.nonce, self.cnonce.as_bytes());
        let mut who = self.hash(&[user, &self.realm, c.password.0.as_bytes()]);
        if self.sess() {
            who = self.hash(&[who.as_bytes(), nonce, cnonce]);
        }
        let what = self.hash(&[b"GET", uri.as_bytes()]);
        let (who, what) = (who.as_bytes(), what.as_bytes());
        let response = match self.qop {
            true => self.hash(&[who, nonce, nc.as_bytes(), cnonce, b"auth", what]),
            false => self.hash(&[who, nonce, what]),
        };
        let mut h = b"Digest ".to_vec();
        for (k, v) in [
            ("username", user),
            ("realm", &self.realm),
            ("nonce", nonce),
            ("uri", uri.as_bytes()),
        ] {
            h.extend(quoted(k, v)?);
            h.extend(b", ");
        }
        h.extend(quoted("response", response.as_bytes())?);
        if let Some(a) = self.algorithm {
            h.extend(format!(", algorithm={a}").bytes());
        }
        if let Some(o) = &self.opaque {
            h.extend(b", ");
            h.extend(quoted("opaque", o)?);
        }
        if self.qop {
            h.extend(format!(", qop=auth, nc={nc}, cnonce=\"{}\"", self.cnonce).bytes());
        }
        let mut v = HeaderValue::from_bytes(&h).ok()?;
        v.set_sensitive(true);
        Some(v)
    }
}

fn random() -> u64 {
    // The standard library takes the keys of its hash tables from the system's random numbers.
    RandomState::new().hash_one(0)
}

fn no_control(v: &[u8]) -> bool {
    !v.iter().any(u8::is_ascii_control)
}

fn quoted(key: &str, v: &[u8]) -> Option<Vec<u8>> {
    let mut out = format!("{key}=\"").into_bytes();
    for b in v {
        if matches!(b, b'"' | b'\\') {
            out.push(b'\\');
        }
        out.push(*b);
    }
    out.push(b'"');
    no_control(v).then_some(out)
}

/// The best of the ways offered that we know, and its realm for the user.
pub fn choose(offers: &[Offer]) -> Option<(Scheme, Option<String>)> {
    let digests = offers.iter().filter(|o| o.scheme == "digest");
    let known = digests.filter_map(|o| Some((Challenge::new(o)?, o.realm())));
    // Of several equal ones the first.
    if let Some((c, realm)) = known.min_by_key(|(c, _)| !c.sha()) {
        return Some((Scheme::Digest(Arc::new(c)), realm));
    }
    let basic = offers.iter().find(|o| o.scheme == "basic")?;
    Some((Scheme::Basic, basic.realm()))
}

/// What sites have asked for in this session, by site and user name.
#[derive(Default)]
pub struct Logins(Mutex<HashMap<(String, String), Scheme>>);

impl Logins {
    pub fn get(&self, site: &Url, user: &str) -> Option<Scheme> {
        lock(&self.0).get(&(site_key(site), user.into())).cloned()
    }

    /// Returns what is to be used from now on.
    pub fn learn(&self, site: &Url, user: &str, new: Scheme) -> Scheme {
        let mut all = lock(&self.0);
        if all.len() >= 1000 {
            // shortcut: forgets all at once, which costs each site one more request
            all.clear();
        }
        let known = all.entry((site_key(site), user.into()));
        let mut known = known.or_insert_with(|| new.clone());
        match (&mut known, &new) {
            // Never back to sending the password itself.
            (Scheme::Digest(_), Scheme::Basic) => {}
            // The same question again: go on counting.
            (Scheme::Digest(a), Scheme::Digest(b)) if a.nonce == b.nonce && a.realm == b.realm => {}
            (known, _) => **known = new,
        }
        known.clone()
    }
}

/// RFC 1321. Broken for signatures, but it is what most servers with Digest still use.
fn md5(data: &[u8]) -> [u8; 16] {
    const TURN: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    msg.resize(msg.len().next_multiple_of(64), 0);
    if data.len() % 64 >= 56 {
        msg.resize(msg.len() + 64, 0);
    }
    let end = msg.len() - 8;
    msg[end..].copy_from_slice(&(data.len() as u64).wrapping_mul(8).to_le_bytes());
    let mut sum = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in msg.as_chunks::<64>().0 {
        let word = |i: usize| {
            let b = &block[i * 4..];
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        };
        let [mut a, mut b, mut c, mut d] = sum;
        for i in 0..64 {
            let (f, at) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), 7 * i % 16),
            };
            // The RFC defines its table like this.
            let k = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let x = a.wrapping_add(f).wrapping_add(k).wrapping_add(word(at));
            let next = b.wrapping_add(x.rotate_left(TURN[i / 16][i % 4]));
            (a, d, c, b) = (d, c, b, next);
        }
        for (s, x) in sum.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(x);
        }
    }
    let mut out = [0; 16];
    for (o, s) in out.as_chunks_mut::<4>().0.iter_mut().zip(sum) {
        o.copy_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headers::offers;

    fn login(user: &str, password: &str) -> Credentials {
        Credentials {
            user: user.into(),
            password: dm_api::Secret(password.into()),
        }
    }
    fn challenge(v: &str, cnonce: &str) -> Challenge {
        let mut c = Challenge::new(&offers(v.as_bytes())[0]).unwrap();
        c.cnonce = cnonce.into();
        c
    }
    fn text(v: Option<HeaderValue>) -> String {
        String::from_utf8(v.unwrap().as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn md5_vectors() {
        let long = "1234567890".repeat(8);
        let block = "a".repeat(64);
        for (i, o) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "d174ab98d277d9f5a5611c2c9f419d9f",
            ),
            (&long, "57edf4a22be3c955ac49da2e2107b67a"),
            (&block[..55], "ef1772b6dff9a122358552954ad0df65"),
            (&block[..56], "3b0c8ac703f828b04c6c197006d17218"),
            (&block, "014842d480b571495a4a0363793f7367"),
        ] {
            assert_eq!(hex(&md5(i.as_bytes())), o, "{i}");
        }
    }

    /// The examples of RFC 7616 (3.9.1) and RFC 2617 (3.5).
    #[test]
    fn answers_of_the_standards() {
        let q = "Digest realm=\"http-auth@example.org\", qop=\"auth, auth-int\", algorithm=ALG, \
                 nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", \
                 opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\"";
        let me = login("Mufasa", "Circle of Life");
        for (alg, response) in [
            ("MD5", "8ca523f5e9506fed4657c9700eebdbec"),
            (
                "SHA-256",
                "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1",
            ),
        ] {
            let c = challenge(
                &q.replace("ALG", alg),
                "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
            );
            let h = text(c.answer(&me, "/dir/index.html"));
            assert!(h.contains(&format!("response=\"{response}\"")), "{h}");
            assert!(
                h.contains(&format!(", algorithm={alg}, ")) && h.contains("nc=00000001,"),
                "{h}"
            );
            assert!(text(c.answer(&me, "/")).contains("nc=00000002,"));
        }
        let q = "Digest realm=\"testrealm@host.com\", qop=\"auth,auth-int\", \
                 nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", \
                 opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"";
        let me = login("Mufasa", "Circle Of Life");
        let h = text(challenge(q, "0a4f113b").answer(&me, "/dir/index.html"));
        assert!(h.contains("\"6629fae49393a05397450978507c4ef1\""), "{h}");
        assert!(!h.contains("algorithm"));
        // Without qop, as in RFC 2069.
        let q = q.replace("qop=\"auth,auth-int\", ", "");
        let h = text(challenge(&q, "0a4f113b").answer(&me, "/dir/index.html"));
        assert!(h.contains("\"670fd8c2df070c60b045671b8b24ff02\""), "{h}");
        assert!(!h.contains("nc=") && !h.contains("qop"));
    }

    #[test]
    fn sessions() {
        let q = "Digest realm=\"r\", nonce=\"n\", algorithm=md5-SESS, qop=auth";
        let h = text(challenge(q, "c").answer(&login("u", "p"), "/"));
        let one = hex(&md5(b"u:r:p"));
        let one = hex(&md5(format!("{one}:n:c").as_bytes()));
        let two = hex(&md5(b"GET:/"));
        let all = hex(&md5(format!("{one}:n:00000001:c:auth:{two}").as_bytes()));
        assert!(h.contains(&all) && h.contains("algorithm=MD5-sess"), "{h}");
    }

    #[test]
    fn odd_names() {
        let q = "Digest realm=\"a \\\"b\\\" \\\\c\", nonce=\"n\"";
        let c = challenge(q, "c");
        assert_eq!(c.realm, b"a \"b\" \\c");
        let h = text(c.answer(&login("Jürg \"x\\", "p"), "/"));
        assert!(h.starts_with("Digest username=\"Jürg \\\"x\\\\\", realm=\"a \\\"b\\\" \\\\c\", "));
        assert_eq!(c.answer(&login("a\r\nX: b", "p"), "/"), None);
        assert_eq!(
            format!("{:?}", c.answer(&login("u", "p"), "/")),
            "Some(Sensitive)"
        );
    }

    #[test]
    fn choices() {
        let of = |all: &[&str]| {
            let all: Vec<Offer> = all.iter().flat_map(|v| offers(v.as_bytes())).collect();
            choose(&all).map(|(s, _)| match s {
                Scheme::Basic => "basic",
                Scheme::Digest(c) if c.sha() => "sha",
                Scheme::Digest(_) => "md5",
            })
        };
        let d = "Digest realm=\"r\", nonce=\"n\"";
        assert_eq!(of(&["Basic realm=\"b\"", d]), Some("md5"));
        assert_eq!(of(&[&format!("Basic realm=\"b\", {d}")]), Some("md5"));
        assert_eq!(of(&[d, &format!("{d}, algorithm=SHA-256")]), Some("sha"));
        for bad in [
            "Digest realm=\"r\"",
            "Digest nonce=\"n\"",
            "Digest realm=\"r\", nonce=\"n\", qop=\"auth-int\"",
            "Digest realm=\"r\", nonce=\"n\", algorithm=SHA-512-256",
            "Digest realm=\"r\", nonce=\"n\", algorithm=MD5-sess",
            "Digest realm=\"r\tx\", nonce=\"n\"",
            "Negotiate",
        ] {
            assert_eq!(of(&[bad]), None, "{bad}");
            assert_eq!(of(&[bad, "Basic"]), Some("basic"), "{bad}");
        }
    }

    #[test]
    fn what_is_remembered() {
        let l = Logins::default();
        let u = |s: &str| Url::parse(s).unwrap();
        let new = |n: &str| {
            let v = format!("Digest realm=\"r\", nonce=\"{n}\"");
            choose(&offers(v.as_bytes())).unwrap().0
        };
        let count = |s: Scheme| match s {
            Scheme::Digest(c) => c.used.fetch_add(1, Ordering::Relaxed),
            Scheme::Basic => panic!(),
        };
        let a = u("http://a.test/x");
        l.learn(&a, "u", Scheme::Basic);
        assert_eq!(count(l.learn(&a, "u", new("1"))), 0);
        assert_eq!(count(l.learn(&a, "u", new("1"))), 1);
        assert_eq!(count(l.learn(&a, "u", Scheme::Basic)), 2);
        assert_eq!(count(l.get(&u("http://A.test:80/y"), "u").unwrap()), 3);
        assert_eq!(count(l.learn(&a, "u", new("2"))), 0);
        assert!(l.get(&a, "v").is_none());
        assert!(l.get(&u("https://a.test/x"), "u").is_none());
        assert!(l.get(&u("http://a.test:81/x"), "u").is_none());
    }
}
