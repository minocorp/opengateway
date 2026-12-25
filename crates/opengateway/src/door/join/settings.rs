use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use toml_edit::{DocumentMut, Item, Table, TableLike, value};

// What a plan has without a gateway, and what a settings file may hold against it.
// https://code.claude.com/docs/en/settings
const CLAUDE_SETS: [(&str, &str); 2] = [
    ("CLAUDE_CODE_PROMPT_CACHE_TTL", "1h"),
    ("CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING", "1"),
];
const CLAUDE_REMOVES: [&str; 6] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];

#[derive(Debug, thiserror::Error)]
pub(crate) enum Unreadable {
    #[error("is not valid JSON: {0}")]
    Json(serde_json::Error),
    #[error("does not hold an object where one is needed: {0}")]
    NotAnObject(&'static str),
    #[error("is not valid TOML: {0}")]
    Toml(toml_edit::TomlError),
}

type Members<'a> = Vec<(String, &'a RawValue)>;

struct InOrder;

impl<'de> Visitor<'de> for InOrder {
    type Value = Members<'de>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut members = Vec::new();
        while let Some(member) = map.next_entry()? {
            members.push(member);
        }
        Ok(members)
    }
}

// Where each member's value stands in the text.
fn members(text: &str) -> Result<Vec<(String, std::ops::Range<usize>)>, Unreadable> {
    let whole: &RawValue = serde_json::from_str(text).map_err(Unreadable::Json)?;
    if !whole.get().starts_with('{') {
        return Err(Unreadable::NotAnObject("settings"));
    }
    let found = serde_json::Deserializer::from_str(text)
        .deserialize_map(InOrder)
        .map_err(Unreadable::Json)?;
    Ok(found
        .into_iter()
        .map(|(key, raw)| {
            let start = raw.get().as_ptr().addr() - text.as_ptr().addr();
            (key, start..start + raw.get().len())
        })
        .collect())
}

fn quoted(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

// The spaces before the first key, which further keys repeat.
fn indent(object: &str) -> Option<&str> {
    let (_, rest) = object.split_once('{')?;
    let space = rest.len() - rest.trim_start().len();
    let (space, rest) = rest.split_at_checked(space)?;
    let (_, indent) = space.rsplit_once('\n')?;
    (!rest.starts_with('}')).then_some(indent)
}

fn get<'a>(object: &'a str, key: &str) -> Result<Option<&'a str>, Unreadable> {
    let found = members(object)?;
    let last = found.into_iter().rev().find(|(name, _)| name == key);
    Ok(last.and_then(|(_, at)| object.get(at)))
}

// Everything else stays as it was, byte for byte.
fn set(object: &str, key: &str, new: &str, outer: &str) -> Result<String, Unreadable> {
    let found = members(object)?;
    let mut text = object.to_owned();
    let mut is_there = false;
    for (name, at) in found.iter().rev() {
        if name == key {
            text.replace_range(at.clone(), new);
            is_there = true;
        }
    }
    if is_there {
        return Ok(text);
    }
    let inner = indent(object).map_or_else(|| format!("{outer}  "), str::to_owned);
    let member = format!("\n{inner}{}: {new}", quoted(key));
    if let Some((_, at)) = found.last() {
        text.insert_str(at.end, &format!(",{member}"));
    } else if let Some(open) = text.find('{')
        && let Some(close) = text.rfind('}')
    {
        text.replace_range(open + 1..close, &format!("{member}\n{outer}"));
    }
    Ok(text)
}

fn remove(object: &str, key: &str) -> Result<String, Unreadable> {
    let mut text = object.to_owned();
    loop {
        let found = members(&text)?;
        let Some(at) = found.iter().position(|(name, _)| name == key) else {
            return Ok(text);
        };
        // A member begins behind the comma or brace that the one before it left.
        let begins = |at: usize| {
            let from = at
                .checked_sub(1)
                .and_then(|before| found.get(before))
                .map_or_else(|| text.find('{').map_or(0, |open| open + 1), |(_, v)| v.end);
            let rest = text.get(from..).unwrap_or_default();
            from + rest
                .find(|c: char| !(c.is_whitespace() || c == ','))
                .unwrap_or_default()
        };
        let end = found.get(at).map_or(0, |(_, v)| v.end);
        let range = if at + 1 < found.len() {
            begins(at)..begins(at + 1)
        } else if let Some((_, before)) = at.checked_sub(1).and_then(|before| found.get(before)) {
            before.end..end
        } else {
            let open = text.find('{').map_or(0, |open| open + 1);
            open..text.rfind('}').unwrap_or(end)
        };
        text.replace_range(range, "");
    }
}

// Claude Code's `settings.json` with the gateway in it.
pub(crate) fn claude(present: &str, origin: &str, key: &str) -> Result<String, Unreadable> {
    let (mark, present) = match present.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", present),
    };
    let present = if present.trim().is_empty() {
        "{}\n"
    } else {
        present
    };
    let mut settings = remove(present, "apiKeyHelper")?;
    let outer = indent(&settings).unwrap_or("  ").to_owned();
    let mut env = get(&settings, "env")?.unwrap_or("{}").to_owned();
    if !env.starts_with('{') {
        return Err(Unreadable::NotAnObject("env"));
    }
    for name in CLAUDE_REMOVES {
        env = remove(&env, name)?;
    }
    let ours = [
        ("ANTHROPIC_BASE_URL", origin),
        ("ANTHROPIC_AUTH_TOKEN", key),
    ];
    for (name, new) in ours.into_iter().chain(CLAUDE_SETS) {
        env = set(&env, name, &quoted(new), &outer)?;
    }
    settings = set(&settings, "env", &env, "")?;
    let mut merged = format!("{mark}{settings}");
    if !merged.ends_with('\n') {
        merged.push('\n');
    }
    Ok(merged)
}

// What was there keeps its place and the comments around it.
fn put(table: &mut dyn TableLike, key: &str, new: Item) {
    let Some(old) = table.get_mut(key) else {
        table.insert(key, new);
        return;
    };
    *old = match (&*old, new) {
        (Item::Value(old), new) => match new.into_value() {
            Ok(mut new) => {
                new.decor_mut().clone_from(old.decor());
                Item::Value(new)
            }
            Err(new) => new,
        },
        (Item::Table(old), Item::Table(mut new)) => {
            new.decor_mut().clone_from(old.decor());
            new.set_position(old.position());
            Item::Table(new)
        }
        (Item::None | Item::Table(_) | Item::ArrayOfTables(_), new) => new,
    };
}

// Codex's `config.toml` with the gateway in it.
// https://developers.openai.com/codex/config-reference
pub(crate) fn codex(present: &str, origin: &str, key: &str) -> Result<String, Unreadable> {
    let mut config: DocumentMut = present.parse().map_err(Unreadable::Toml)?;
    put(&mut *config, "model_provider", value("opengateway"));
    // A chosen profile's own provider would win over the one above.
    let profile = config
        .get("profile")
        .and_then(Item::as_str)
        .map(str::to_owned);
    if let Some(profile) = profile
        && let Some(profile) = config
            .get_mut("profiles")
            .and_then(|profiles| profiles.get_mut(&profile))
            .and_then(Item::as_table_like_mut)
    {
        profile.remove("model_provider");
    }
    let providers = config.entry("model_providers").or_insert_with(|| {
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    let Some(providers) = providers.as_table_like_mut() else {
        return Err(Unreadable::NotAnObject("model_providers"));
    };
    let mut ours = Table::new();
    ours.insert("name", value("OpenGateway"));
    ours.insert("base_url", value(format!("{origin}/v1")));
    ours.insert("wire_api", value("responses"));
    ours.insert("experimental_bearer_token", value(key));
    put(providers, "opengateway", Item::Table(ours));
    Ok(config.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn merged(present: &str) -> String {
        claude(present, "http://gate:8787", "og_k").unwrap()
    }

    fn env(text: &str) -> Value {
        serde_json::from_str::<Value>(text).unwrap()["env"].clone()
    }

    #[test]
    fn a_new_claude_file_holds_the_gateway() {
        let new = merged("");
        assert_eq!(
            env(&new),
            json!({
                "ANTHROPIC_BASE_URL": "http://gate:8787",
                "ANTHROPIC_AUTH_TOKEN": "og_k",
                "CLAUDE_CODE_PROMPT_CACHE_TTL": "1h",
                "CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING": "1",
            })
        );
        assert!(new.ends_with("}\n"));
    }

    #[test]
    fn every_other_byte_of_a_claude_file_stays() {
        let present = "{\n\t\"model\":  \"opus\",\n\t\"env\": {\n\t\t\"MINE\": \"1\"\n\t},\n\t\"n\": 1.50e3\n}\n";
        let new = merged(present);
        assert!(new.starts_with("{\n\t\"model\":  \"opus\",\n\t\"env\": {\n\t\t\"MINE\": \"1\",\n\t\t\"ANTHROPIC_BASE_URL\""));
        assert!(new.ends_with("\n\t},\n\t\"n\": 1.50e3\n}\n"), "{new}");
    }

    #[test]
    fn what_would_fight_with_the_gateway_goes() {
        let present = r#"{"apiKeyHelper":"x","env":{"ANTHROPIC_API_KEY":"old","A":"1","CLAUDE_CODE_USE_BEDROCK":"1"},"z":[{"apiKeyHelper":1}]}"#;
        let new = merged(present);
        let parsed: Value = serde_json::from_str(&new).unwrap();
        assert_eq!(parsed.get("apiKeyHelper"), None);
        assert_eq!(parsed["z"], json!([{ "apiKeyHelper": 1 }]));
        assert_eq!(parsed["env"].get("ANTHROPIC_API_KEY"), None);
        assert_eq!(parsed["env"].get("CLAUDE_CODE_USE_BEDROCK"), None);
        assert_eq!(parsed["env"]["A"], "1");
    }

    #[test]
    fn members_leave_whole_from_any_place() {
        for (present, left) in [
            (r#"{"apiKeyHelper":1}"#, json!({})),
            (r#"{"a":1,"apiKeyHelper":2}"#, json!({ "a": 1 })),
            (r#"{"apiKeyHelper":2,"a":1}"#, json!({ "a": 1 })),
            (
                r#"{"a":1,"apiKeyHelper":2,"b":",}"}"#,
                json!({ "a": 1, "b": ",}" }),
            ),
        ] {
            let new = remove(present, "apiKeyHelper").unwrap();
            assert_eq!(serde_json::from_str::<Value>(&new).unwrap(), left, "{new}");
        }
    }

    #[test]
    fn merging_twice_changes_nothing() {
        let once = merged("{\n  \"env\": {}\n}\n");
        assert_eq!(merged(&once), once);
        let once = codex("model = \"x\"\n", "http://a", "k").unwrap();
        assert_eq!(codex(&once, "http://a", "k").unwrap(), once);
    }

    #[test]
    fn a_broken_file_is_said_to_be_broken() {
        assert!(matches!(
            claude("{ // no\n}", "o", "k"),
            Err(Unreadable::Json(_))
        ));
        assert!(matches!(
            claude("[1]", "o", "k"),
            Err(Unreadable::NotAnObject(_))
        ));
        assert!(matches!(
            claude(r#"{"env":1}"#, "o", "k"),
            Err(Unreadable::NotAnObject("env"))
        ));
        assert!(matches!(codex("a = ", "o", "k"), Err(Unreadable::Toml(_))));
    }

    #[test]
    fn codex_keeps_its_comments_and_tables() {
        let present = "# mine\nmodel = \"gpt-6.1-sol\" # this one\nprofile = \"work\"\n\n\
            [profiles.work]\nmodel_provider = \"openai\"\n\n[model_providers.other]\nname = \"Other\"\n";
        let new = codex(present, "http://gate:8787", "og_k").unwrap();
        assert!(
            new.starts_with("# mine\nmodel = \"gpt-6.1-sol\" # this one\n"),
            "{new}"
        );
        assert!(new.contains("model_provider = \"opengateway\""));
        assert!(new.contains("[model_providers.other]\nname = \"Other\""));
        assert!(new.contains("[model_providers.opengateway]\nname = \"OpenGateway\""));
        assert!(new.contains("base_url = \"http://gate:8787/v1\""));
        assert!(new.contains("experimental_bearer_token = \"og_k\""));
        assert!(!new.contains("model_provider = \"openai\""));
    }

    #[test]
    fn codex_keeps_the_comments_around_what_is_replaced() {
        let present = "# mine\nmodel_provider = \"openai\" # until July\n\n\
            # the gateway\n[model_providers.opengateway] # here\nname = \"Old\"\n\n[tui]\n";
        let new = codex(present, "http://gate:8787", "og_k").unwrap();
        assert!(
            new.starts_with("# mine\nmodel_provider = \"opengateway\" # until July\n"),
            "{new}"
        );
        assert!(
            new.contains("# the gateway\n[model_providers.opengateway] # here\n"),
            "{new}"
        );
        assert!(new.ends_with("[tui]\n"), "{new}");
    }

    #[test]
    fn codex_joins_twice_in_a_table_of_one_line() {
        let once = codex("model_providers = {   }\n", "http://a", "k").unwrap();
        assert_eq!(codex(&once, "http://a", "k").unwrap(), once);
    }
}
