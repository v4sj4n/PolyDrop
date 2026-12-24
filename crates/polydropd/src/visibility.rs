//! When this computer can be found, and when it hides again.
//!
//! Hiding on screen lock and sleep is not built yet, so "until the screen locks"
//! is refused rather than promised.

use polydrop_dbus::{Error, UNTIL_LOCK};

#[derive(Default)]
pub struct Visibility {
    /// Seconds since 1970. 0 is hidden, which is always how the service starts.
    until: u64,
}

impl Visibility {
    pub fn until(&self) -> u64 {
        self.until
    }

    pub fn is_visible(&self) -> bool {
        self.until > 0
    }

    pub fn set(&mut self, seconds: u32, now: u64) -> Result<(), Error> {
        self.until = match seconds {
            0 => 0,
            UNTIL_LOCK => {
                return Err(Error::NotSupported(
                    "Staying visible until the screen locks is not available yet. Choose a time."
                        .into(),
                ));
            }
            seconds => now + u64::from(seconds),
        };
        Ok(())
    }

    /// Hides when the deadline has passed. Returns whether that just happened.
    pub fn expire(&mut self, now: u64) -> bool {
        let over = self.until > 0 && now >= self.until;
        if over {
            self.until = 0;
        }
        over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_hidden_and_hides_at_the_deadline() {
        let mut visibility = Visibility::default();
        assert!(!visibility.is_visible());
        visibility.set(600, 1000).unwrap();
        assert!(!visibility.expire(1599));
        assert!(visibility.is_visible());
        assert!(visibility.expire(1600));
        assert!(!visibility.is_visible());
        assert!(!visibility.expire(1601));
    }

    #[test]
    fn until_lock_is_refused_and_changes_nothing() {
        let mut visibility = Visibility::default();
        assert!(visibility.set(UNTIL_LOCK, 1000).is_err());
        assert!(!visibility.is_visible());
    }
}
