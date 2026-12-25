use std::fmt;
use std::marker::PhantomData;

use serde::de::value::StrDeserializer;
use serde::de::{
    Deserialize, Deserializer, Error, IgnoredAny, IntoDeserializer as _, SeqAccess, Visitor,
};

#[derive(Debug)]
pub(super) enum Flexible<T, S = IgnoredAny> {
    Text(S),
    List(Vec<T>),
}

impl<T, S> Flexible<T, S> {
    pub(super) fn items(&self) -> &[T] {
        match self {
            Self::Text(_) => &[],
            Self::List(items) => items,
        }
    }

    pub(super) fn is_present(&self) -> bool {
        match self {
            Self::Text(_) => true,
            Self::List(items) => !items.is_empty(),
        }
    }
}

pub(super) fn items<T, S>(value: Option<&Flexible<T, S>>) -> &[T] {
    value.map_or(&[], Flexible::items)
}

impl<'de, T: Deserialize<'de>, S: Deserialize<'de>> Deserialize<'de> for Flexible<T, S> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FlexibleVisitor(PhantomData))
    }
}

struct FlexibleVisitor<T, S>(PhantomData<(T, S)>);

impl<'de, T: Deserialize<'de>, S: Deserialize<'de>> Visitor<'de> for FlexibleVisitor<T, S> {
    type Value = Flexible<T, S>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string or an array")
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
        let text: StrDeserializer<'_, E> = value.into_deserializer();
        S::deserialize(text).map(Flexible::Text)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Flexible::List(items))
    }
}
