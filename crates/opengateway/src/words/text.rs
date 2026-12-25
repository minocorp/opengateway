use std::fmt;

// A sentence in which the names of accounts are emphasized.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Text(Vec<Part>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Part {
    Plain(String),
    Name(String),
}

impl Text {
    pub(crate) fn say(mut self, words: impl Into<String>) -> Self {
        self.0.push(Part::Plain(words.into()));
        self
    }

    // Of "Claude A" the name is "A".
    pub(crate) fn account(self, label: &str) -> Self {
        let (vendor, name) = label.rsplit_once(' ').unwrap_or(("", label));
        let mut text = if vendor.is_empty() {
            self
        } else {
            self.say(format!("{vendor} "))
        };
        text.0.push(Part::Name(name.to_owned()));
        text
    }

    // "Claude A, Claude B and ChatGPT C"
    pub(crate) fn accounts<S: AsRef<str>>(mut self, labels: &[S]) -> Self {
        for (at, label) in labels.iter().enumerate() {
            if at > 0 {
                let last = at + 1 == labels.len();
                self = self.say(if last { " and " } else { ", " });
            }
            self = self.account(label.as_ref());
        }
        self
    }

    pub(crate) fn parts(&self) -> &[Part] {
        &self.0
    }
}

impl From<&str> for Text {
    fn from(words: &str) -> Self {
        Self::default().say(words)
    }
}

impl From<String> for Text {
    fn from(words: String) -> Self {
        Self::default().say(words)
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|part| match part {
            Part::Plain(words) | Part::Name(words) => f.write_str(words),
        })
    }
}
