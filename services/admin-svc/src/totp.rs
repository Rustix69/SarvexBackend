//! Time-based one-time passwords (RFC 6238, HMAC-SHA1, 6 digits, 30 s), the encryption of the stored
//! secret, recovery codes, and the optional IP allow-list.

use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng},
    Aes256Gcm, Key, Nonce,
};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::net::IpAddr;

pub const STEP_SECS: i64 = 30;
pub const DIGITS: u32 = 6;
pub const SECRET_BYTES: usize = 20;
pub const RECOVERY_CODE_COUNT: usize = 8;
const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32(data: &[u8]) -> String {
    let (mut out, mut buffer, mut bits) = (String::new(), 0u32, 0u32);
    for &byte in data {
        buffer = (buffer << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buffer >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn new_secret() -> Vec<u8> {
    let mut secret = vec![0u8; SECRET_BYTES];
    OsRng.fill_bytes(&mut secret);
    secret
}

/// The code for one 30-second step.
pub fn code_at_step(secret: &[u8], step: u64) -> String {
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(secret).expect("hmac accepts any key length");
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    format!(
        "{:0width$}",
        binary % 10u32.pow(DIGITS),
        width = DIGITS as usize
    )
}

/// Checks a code against the current step and one step either side (clock drift). Returns the step
/// that matched, which the caller stores so the same code cannot be used twice.
pub fn verify_code(secret: &[u8], code: &str, now_unix: i64, last_used_step: i64) -> Option<i64> {
    let code = code.trim().replace(' ', "");
    if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = now_unix.div_euclid(STEP_SECS);
    let mut matched = None;
    // Compare every candidate (no early exit) so timing does not say which step was close.
    for step in current - 1..=current + 1 {
        if step > last_used_step
            && step >= 0
            && constant_eq(
                code_at_step(secret, step as u64).as_bytes(),
                code.as_bytes(),
            )
        {
            matched = Some(step);
        }
    }
    matched
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The text an authenticator app turns into an entry.
pub fn otpauth_uri(account: &str, secret: &[u8]) -> String {
    format!("otpauth://totp/Sarvaex%20Admin:{account}?secret={}&issuer=Sarvaex%20Admin&algorithm=SHA1&digits=6&period=30", base32(secret))
}

// ---------------------------------------------------------------------------
// Secret at rest: AES-256-GCM, 12-byte random nonce stored in front of the ciphertext.
// ---------------------------------------------------------------------------

pub fn parse_key(hex: &str) -> Option<[u8; 32]> {
    let hex = hex.trim();
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

pub fn encrypt(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let mut out = nonce.to_vec();
    out.extend(
        cipher
            .encrypt(&nonce, plaintext)
            .expect("aes-gcm encryption does not fail"),
    );
    out
}

pub fn decrypt(key: &[u8; 32], stored: &[u8]) -> Option<Vec<u8>> {
    if stored.len() < 12 + 16 {
        return None;
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    cipher
        .decrypt(Nonce::from_slice(&stored[..12]), &stored[12..])
        .ok()
}

// ---------------------------------------------------------------------------
// Recovery codes: 10 random characters, shown once as `xxxxx-xxxxx`; only SHA-256 hashes are kept
// (the codes are random with ~50 bits of entropy, so a fast hash is enough).
// ---------------------------------------------------------------------------

pub fn new_recovery_codes() -> Vec<String> {
    (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let mut raw = [0u8; 10];
            OsRng.fill_bytes(&mut raw);
            let chars: String = raw
                .iter()
                .map(|b| B32[(*b & 31) as usize].to_ascii_lowercase() as char)
                .collect();
            format!("{}-{}", &chars[..5], &chars[5..])
        })
        .collect()
}

/// Lower-case, dashes and spaces removed, so `ABCDE-fghij` and `abcdefghij` are the same code.
pub fn normalize_recovery_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn hash_recovery_code(code: &str) -> String {
    let digest = Sha256::digest(normalize_recovery_code(code).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// IP allow-list
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a.parse::<IpAddr>().ok()?, Some(p.parse::<u8>().ok()?)),
            None => (text.parse::<IpAddr>().ok()?, None),
        };
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(Self { net: addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        fn mask_eq(a: &[u8], b: &[u8], prefix: u8) -> bool {
            let full = (prefix / 8) as usize;
            if a[..full] != b[..full] {
                return false;
            }
            let rest = prefix % 8;
            rest == 0 || (a[full] ^ b[full]) >> (8 - rest) == 0
        }
        match (self.net, ip) {
            (IpAddr::V4(n), IpAddr::V4(i)) => mask_eq(&n.octets(), &i.octets(), self.prefix),
            (IpAddr::V6(n), IpAddr::V6(i)) => mask_eq(&n.octets(), &i.octets(), self.prefix),
            _ => false,
        }
    }
}

/// An empty list allows everyone.
pub fn ip_allowed(list: &[Cidr], ip: &str) -> bool {
    if list.is_empty() {
        return true;
    }
    ip.parse::<IpAddr>()
        .map(|addr| list.iter().any(|c| c.contains(addr)))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 6238 appendix B test vectors, SHA-1 secret "12345678901234567890", 8 digits truncated to 6.
    #[test]
    fn matches_the_rfc_6238_vectors() {
        let secret = b"12345678901234567890";
        for (time, expected) in [
            (59u64, "287082"),
            (1111111109, "081804"),
            (1111111111, "050471"),
            (1234567890, "005924"),
            (2000000000, "279037"),
        ] {
            assert_eq!(code_at_step(secret, time / 30), expected, "t={time}");
        }
    }

    #[test]
    fn base32_matches_rfc_4648() {
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32(b"fooba"), "MZXW6YTB");
        assert_eq!(base32(b"f"), "MY");
    }

    #[test]
    fn a_code_works_once_and_tolerates_one_step_of_drift() {
        let secret = b"12345678901234567890";
        let now = 1_111_111_111i64;
        let step = now / 30;
        let code = code_at_step(secret, step as u64);
        assert_eq!(verify_code(secret, &code, now, 0), Some(step));
        assert_eq!(
            verify_code(secret, &code, now, step),
            None,
            "replay of the same step"
        );
        let earlier = code_at_step(secret, (step - 1) as u64);
        assert_eq!(
            verify_code(secret, &earlier, now, 0),
            Some(step - 1),
            "one step behind"
        );
        let far = code_at_step(secret, (step - 3) as u64);
        assert_eq!(
            verify_code(secret, &far, now, 0),
            None,
            "three steps behind"
        );
        assert_eq!(verify_code(secret, "12345", now, 0), None);
        assert_eq!(verify_code(secret, "12a456", now, 0), None);
        assert_eq!(
            verify_code(secret, &format!("{} {}", &code[..3], &code[3..]), now, 0),
            Some(step),
            "spaces ignored"
        );
    }

    #[test]
    fn the_secret_encrypts_and_tampering_is_caught() {
        let key = parse_key(&"ab".repeat(32)).unwrap();
        let secret = new_secret();
        let stored = encrypt(&key, &secret);
        assert_ne!(&stored[12..12 + secret.len()], secret.as_slice());
        assert_eq!(decrypt(&key, &stored).as_deref(), Some(secret.as_slice()));
        let mut tampered = stored.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(decrypt(&key, &tampered).is_none());
        assert!(
            decrypt(&parse_key(&"cd".repeat(32)).unwrap(), &stored).is_none(),
            "another key"
        );
        assert!(parse_key("short").is_none());
        assert!(parse_key(&"zz".repeat(32)).is_none());
        assert_ne!(
            encrypt(&key, &secret),
            encrypt(&key, &secret),
            "fresh nonce each time"
        );
    }

    #[test]
    fn recovery_codes_are_distinct_and_hash_the_same_however_typed() {
        let codes = new_recovery_codes();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        let unique: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!(unique.len(), RECOVERY_CODE_COUNT);
        let code = &codes[0];
        assert_eq!(code.len(), 11);
        assert_eq!(
            hash_recovery_code(code),
            hash_recovery_code(&code.to_uppercase().replace('-', " "))
        );
        assert_ne!(hash_recovery_code(&codes[0]), hash_recovery_code(&codes[1]));
    }

    #[test]
    fn the_allow_list_matches_networks() {
        let list: Vec<Cidr> = ["203.0.113.0/24", "198.51.100.7", "2001:db8::/32"]
            .iter()
            .map(|s| Cidr::parse(s).unwrap())
            .collect();
        assert!(ip_allowed(&list, "203.0.113.200"));
        assert!(!ip_allowed(&list, "203.0.114.1"));
        assert!(ip_allowed(&list, "198.51.100.7"));
        assert!(!ip_allowed(&list, "198.51.100.8"));
        assert!(ip_allowed(&list, "2001:db8:1::5"));
        assert!(!ip_allowed(&list, "2001:db9::1"));
        assert!(
            !ip_allowed(&list, "not-an-ip"),
            "an unparseable address is refused when a list exists"
        );
        assert!(ip_allowed(&[], "anything"), "no list means open");
        assert!(Cidr::parse("10.0.0.0/33").is_none());
        assert!(Cidr::parse("nonsense").is_none());
        assert!(Cidr::parse("10.0.0.0/21")
            .unwrap()
            .contains("10.0.7.255".parse().unwrap()));
        assert!(!Cidr::parse("10.0.0.0/21")
            .unwrap()
            .contains("10.0.8.0".parse().unwrap()));
    }
}
