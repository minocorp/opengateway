use std::collections::HashMap;
use std::sync::Mutex;

use crate::id::{AccountId, KeyId};
use crate::ops::key;

const AFFINITY_PREFIX: &str = "og-";
const AFFINITY_HEX_LEN: usize = 32;

#[derive(Debug, Default)]
pub(crate) struct Sessions {
    pins: Mutex<HashMap<(String, String), Pin>>,
}

#[derive(Debug, Clone)]
struct Pin {
    account: AccountId,
    expires_at: i64,
}

impl Sessions {
    pub(crate) fn resolve<T>(
        &self,
        key: Option<&str>,
        model: &str,
        now: i64,
        ttl: i64,
        choose: impl FnOnce(Option<&AccountId>) -> Option<(AccountId, T)>,
    ) -> Option<T> {
        let Some(key) = key else {
            return choose(None).map(|(_, value)| value);
        };
        let mut pins = self
            .pins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pins.retain(|_, pin| pin.expires_at > now);
        let slot = (key.to_owned(), model.to_owned());
        let pinned = pins.get(&slot).map(|pin| pin.account.clone());
        let (account, value) = choose(pinned.as_ref())?;
        pins.insert(
            slot,
            Pin {
                account,
                expires_at: now + ttl,
            },
        );
        Some(value)
    }
}

pub(crate) fn affinity(session: Option<&str>, key_id: &KeyId) -> String {
    session.map_or_else(
        || {
            let digest = key::hash(key_id.as_str());
            let short = digest.get(..AFFINITY_HEX_LEN).unwrap_or(&digest);
            format!("{AFFINITY_PREFIX}{short}")
        },
        str::to_owned,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> AccountId {
        AccountId::from_stored(raw.to_owned())
    }

    #[test]
    fn pins_per_session_and_model() {
        let sessions = Sessions::default();
        let a = id("acc_a");
        let b = id("acc_b");
        let first = sessions.resolve(Some("s"), "opus", 0, 300, |pinned| {
            assert_eq!(pinned, None);
            Some((a.clone(), ()))
        });
        assert_eq!(first, Some(()));
        sessions.resolve(Some("s"), "opus", 10, 300, |pinned| {
            assert_eq!(pinned, Some(&a));
            Some((a.clone(), ()))
        });
        sessions.resolve(Some("s"), "haiku", 10, 300, |pinned| {
            assert_eq!(pinned, None);
            Some((b.clone(), ()))
        });
    }

    #[test]
    fn expires_after_ttl_since_last_use() {
        let sessions = Sessions::default();
        let a = id("acc_a");
        let b = id("acc_b");
        sessions.resolve(Some("s"), "m", 0, 300, |_| Some((a.clone(), ())));
        sessions.resolve(Some("s"), "m", 299, 300, |pinned| {
            assert_eq!(pinned, Some(&a));
            Some((a.clone(), ()))
        });
        sessions.resolve(Some("s"), "m", 600, 300, |pinned| {
            assert_eq!(pinned, None);
            Some((b.clone(), ()))
        });
    }

    #[test]
    fn affinity_prefers_session_and_falls_back_to_a_stable_key_digest() {
        let key = KeyId::from_stored("key_1".to_owned());
        let other = KeyId::from_stored("key_2".to_owned());
        assert_eq!(affinity(Some("sess"), &key), "sess");
        let fallback = affinity(None, &key);
        assert_eq!(fallback, affinity(None, &key));
        assert_ne!(fallback, affinity(None, &other));
        assert!(fallback.starts_with("og-"));
        assert_eq!(fallback.len(), 3 + 32);
        assert!(!fallback.contains("key_1"));
    }

    #[test]
    fn requests_without_session_key_are_not_pinned() {
        let sessions = Sessions::default();
        let a = id("acc_a");
        sessions.resolve(None, "m", 0, 300, |_| Some((a.clone(), ())));
        sessions.resolve(None, "m", 1, 300, |pinned| {
            assert_eq!(pinned, None);
            Some((a.clone(), ()))
        });
    }
}
