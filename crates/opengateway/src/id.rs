use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const MAX_NAME_LEN: usize = 40;
const CROCKFORD: [u8; 32] = *b"0123456789abcdefghjkmnpqrstvwxyz";
const ACCOUNT_PREFIX: &str = "acc_";
const KEY_PREFIX: &str = "key_";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum IdError {
    #[error("random source unavailable")]
    Random,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct AccountId(String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct KeyId(String);

impl AccountId {
    pub(crate) fn generate() -> Result<Self, IdError> {
        Ok(Self(format!("{ACCOUNT_PREFIX}{}", ulid()?)))
    }

    pub(crate) fn from_stored(raw: String) -> Self {
        Self(raw)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl KeyId {
    pub(crate) fn generate() -> Result<Self, IdError> {
        Ok(Self(format!("{KEY_PREFIX}{}", ulid()?)))
    }

    pub(crate) fn from_stored(raw: String) -> Self {
        Self(raw)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for AccountId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for KeyId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum NameError {
    #[error("enter a name")]
    Empty,
    #[error("use at most {MAX_NAME_LEN} characters")]
    TooLong,
    #[error("use letters, digits, - _ and .")]
    BadCharacter,
    #[error("that name is already used")]
    Taken,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Name(String);

impl Name {
    pub(crate) fn parse(raw: &str) -> Result<Self, NameError> {
        if raw.is_empty() {
            return Err(NameError::Empty);
        }
        if raw.chars().count() > MAX_NAME_LEN {
            return Err(NameError::TooLong);
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(NameError::BadCharacter);
        }
        Ok(Self(raw.to_owned()))
    }

    pub(crate) fn parse_unique(raw: &str, taken: &[String]) -> Result<Self, NameError> {
        let name = Self::parse(raw)?;
        if taken.iter().any(|existing| existing == name.as_str()) {
            return Err(NameError::Taken);
        }
        Ok(name)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn ulid() -> Result<String, IdError> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    let mut random = [0_u8; 10];
    getrandom::fill(&mut random).map_err(|_| IdError::Random)?;
    let mut bytes = [0_u8; 16];
    let ts = millis.to_be_bytes();
    if let (Some(dst), Some(src)) = (bytes.get_mut(..6), ts.get(2..8)) {
        dst.copy_from_slice(src);
    }
    if let Some(dst) = bytes.get_mut(6..16) {
        dst.copy_from_slice(&random);
    }
    let bits = u128::from_be_bytes(bytes);
    let mut out = String::with_capacity(26);
    for shift in (0..26).rev() {
        let index = usize::try_from((bits >> (shift * 5)) & 0x1f).unwrap_or(0);
        let ch = CROCKFORD.get(index).copied().unwrap_or(b'0');
        out.push(char::from(ch));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_prefixed_ulid_ids() {
        let a = AccountId::generate().unwrap();
        let b = AccountId::generate().unwrap();
        assert!(a.as_str().starts_with("acc_"));
        assert_eq!(a.as_str().len(), 30);
        assert_ne!(a, b);
        assert!(
            a.as_str()
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        );

        let k = KeyId::generate().unwrap();
        assert!(k.as_str().starts_with("key_"));
        assert_eq!(k.as_str().len(), 30);
    }

    #[test]
    fn validates_names() {
        assert_eq!(
            Name::parse("claude-max_1.a").unwrap().as_str(),
            "claude-max_1.a"
        );
        assert_eq!(Name::parse(""), Err(NameError::Empty));
        assert_eq!(Name::parse("a b"), Err(NameError::BadCharacter));
        assert_eq!(Name::parse("a/b"), Err(NameError::BadCharacter));
        assert_eq!(Name::parse(&"a".repeat(41)), Err(NameError::TooLong));
        assert_eq!(
            Name::parse_unique("a", &["a".to_owned()]),
            Err(NameError::Taken)
        );
    }
}
