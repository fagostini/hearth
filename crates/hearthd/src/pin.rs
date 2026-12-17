//! The parent PIN: typed at the PC when the phone isn't at hand (relay down, phone lost).
//! Stored salted and stretched; guesses are limited per child account.
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// 4 to 12 digits.
pub fn valid(pin: &str) -> bool {
    (4..=12).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

fn stretch(salt: &[u8], pin: &str) -> Vec<u8> {
    let mut h = Sha256::digest([salt, pin.as_bytes()].concat()).to_vec();
    for _ in 0..200_000 {
        h = Sha256::digest(&h).to_vec();
    }
    h
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// "salt$hash" for the database.
pub fn make(pin: &str) -> String {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).expect("OS random number generator");
    format!("{}${}", hex(&salt), hex(&stretch(&salt, pin)))
}

pub fn check(stored: &str, pin: &str) -> bool {
    let Some((salt, hash)) = stored.split_once('$').and_then(|(s, h)| Some((unhex(s)?, unhex(h)?))) else { return false };
    let got = stretch(&salt, pin);
    got.len() == hash.len() && got.iter().zip(&hash).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Wrong guesses per child account: after MAX_FAILS, no more tries for LOCKOUT.
pub const MAX_FAILS: u32 = 5;
pub const LOCKOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct Limiter(HashMap<u32, (u32, Instant)>);

impl Limiter {
    /// May `uid` try now?
    pub fn open(&mut self, uid: u32, now: Instant) -> bool {
        match self.0.get(&uid) {
            Some(&(n, since)) if n >= MAX_FAILS && now - since < LOCKOUT => false,
            Some(&(n, since)) if n >= MAX_FAILS || now - since >= LOCKOUT => {
                self.0.remove(&uid);
                true
            }
            _ => true,
        }
    }

    /// Note a wrong guess; true when it was the last one allowed.
    pub fn fail(&mut self, uid: u32, now: Instant) -> bool {
        let e = self.0.entry(uid).or_insert((0, now));
        e.0 += 1;
        e.1 = now;
        e.0 >= MAX_FAILS
    }

    pub fn ok(&mut self, uid: u32) {
        self.0.remove(&uid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_hash_and_limits() {
        assert!(valid("1234") && valid("123456789012"));
        assert!(!valid("123") && !valid("12a4") && !valid("1234567890123") && !valid(""));
        let s = make("2468");
        assert!(check(&s, "2468"));
        assert!(!check(&s, "2469"));
        assert_ne!(make("2468"), s, "salted");
        assert!(!check("garbage", "2468") && !check("zz$zz", "2468"));

        let (mut l, t) = (Limiter::default(), Instant::now());
        for i in 1..MAX_FAILS {
            assert!(l.open(1001, t));
            assert!(!l.fail(1001, t), "guess {i}");
        }
        assert!(l.fail(1001, t), "the fifth wrong guess locks");
        assert!(!l.open(1001, t + Duration::from_secs(60)));
        assert!(l.open(1002, t), "per account");
        assert!(l.open(1001, t + LOCKOUT), "open again after the lockout");
        l.fail(1001, t);
        l.ok(1001);
        assert!(l.open(1001, t), "a right PIN clears the count");
    }
}
