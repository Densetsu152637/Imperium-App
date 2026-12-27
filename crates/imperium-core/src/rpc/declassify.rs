//! The single-use challenges behind `session.declassify`. Lifting a conversation's secret labels
//! is the user's decision, taken in the desktop app's native dialog: the app asks for a challenge
//! for one session and answers it once, on the same connection, after the user confirmed.

/// How long a challenge can be answered.
const CHALLENGE_MS: u64 = 120_000;
/// Challenges one connection may hold open.
const MAX_OPEN: usize = 8;

#[derive(Debug, Default)]
pub(super) struct Challenges {
    /// Token, session and expiry.
    open: Vec<(String, String, u64)>,
}

impl Challenges {
    /// A new challenge for `session`, and when it expires.
    pub(super) fn issue(&mut self, session: &str, now_ms: u64) -> (String, u64) {
        self.open.retain(|(_, _, expires)| *expires > now_ms);
        if self.open.len() >= MAX_OPEN {
            self.open.remove(0);
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let expires = now_ms.saturating_add(CHALLENGE_MS);
        self.open.push((token.clone(), session.to_owned(), expires));
        (token, expires)
    }

    /// Takes the challenge `token`, which is gone whatever the answer, and checks that it was
    /// issued for `session` and has not expired.
    pub(super) fn redeem(&mut self, token: &str, session: &str, now_ms: u64) -> Result<(), String> {
        let index = self
            .open
            .iter()
            .position(|(open, _, _)| {
                constant_time_eq::constant_time_eq(open.as_bytes(), token.as_bytes())
            })
            .ok_or("unknown challenge: it is answered once, on the connection that asked for it")?;
        let (_, issued_for, expires) = self.open.remove(index);
        if expires <= now_ms {
            return Err("the challenge expired: ask for a new one".into());
        }
        if issued_for != session {
            return Err("the challenge was issued for another session".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_challenge_works_once_for_its_session_and_until_it_expires() {
        let mut challenges = Challenges::default();
        let (token, expires) = challenges.issue("a", 1_000);
        assert!(challenges.redeem(&token, "a", 1_001).is_ok());
        assert!(challenges.redeem(&token, "a", 1_001).is_err(), "reused");
        let (token, _) = challenges.issue("a", 1_000);
        assert!(
            challenges.redeem(&token, "b", 1_001).is_err(),
            "other session"
        );
        assert!(
            challenges.redeem(&token, "a", 1_001).is_err(),
            "gone anyway"
        );
        let (token, _) = challenges.issue("a", 1_000);
        assert!(challenges.redeem(&token, "a", expires).is_err(), "expired");
        assert!(challenges.redeem("", "a", 1_001).is_err());
    }
}
