use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::DecodeError;

// The options of a request that nothing reads, named for the note that says so.
pub(crate) type Dropped = BTreeSet<String>;

// One object of a request. What is not taken out of it is dropped.
pub(crate) struct Fields<'a> {
    at: &'static str,
    map: BTreeMap<String, &'a RawValue>,
}

impl<'a> Fields<'a> {
    pub(crate) fn new(text: &'a str, at: &'static str) -> Result<Self, DecodeError> {
        let map = serde_json::from_str(text)?;
        Ok(Self { at, map })
    }

    pub(crate) fn take<T: Deserialize<'a>>(
        &mut self,
        key: &str,
    ) -> Result<Option<T>, DecodeError> {
        match self.map.remove(key) {
            Some(raw) if raw.get() != "null" => serde_json::from_str(raw.get())
                .map(Some)
                .map_err(|error| DecodeError::Json(format!("{}{key}: {error}", self.at))),
            Some(_) | None => Ok(None),
        }
    }

    pub(crate) fn need<T: Deserialize<'a>>(&mut self, key: &str) -> Result<T, DecodeError> {
        self.take(key)?
            .ok_or_else(|| DecodeError::Json(format!("{}{key} is missing", self.at)))
    }

    pub(crate) fn kind(&mut self) -> Result<String, DecodeError> {
        Ok(self.take("type")?.unwrap_or_default())
    }

    pub(crate) fn ignore(&mut self, keys: &[&str]) {
        for key in keys {
            self.map.remove(*key);
        }
    }

    pub(crate) fn finish(self, dropped: &mut Dropped) {
        for (key, raw) in self.map {
            if raw.get() != "null" {
                dropped.insert(format!("{}{key}", self.at));
            }
        }
    }
}

// Both APIs accept a plain string where they accept a list of blocks.
pub(crate) enum Content<'a> {
    Text(String),
    List(Vec<&'a RawValue>),
}

impl<'a> Content<'a> {
    pub(crate) fn of(raw: &'a RawValue) -> Result<Self, DecodeError> {
        Ok(if raw.get().starts_with('"') {
            Self::Text(serde_json::from_str(raw.get())?)
        } else {
            Self::List(serde_json::from_str(raw.get())?)
        })
    }
}
