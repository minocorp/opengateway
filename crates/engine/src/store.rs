use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::decide::{Out, Vendor, Why};

const KEPT: i64 = 30 * 86_400_000;
const TOUCH: i64 = 86_400_000;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct Login {
    pub(crate) name: String,
    pub(crate) vendor: Vendor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    pub(crate) token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refresh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) account_id: Option<String>,
    #[serde(default)]
    pub(crate) plan: bool,
    // The model this plan stands in with; vendors whose plans have no list need it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Config {
    pub(crate) client_key: String,
    // The key written into Claude Code's settings; no other program is given it.
    pub(crate) claude_code_key: String,
    pub(crate) accounts: Vec<Login>,
}

#[derive(Debug)]
pub(crate) struct Credentials {
    path: PathBuf,
    config: Mutex<Config>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    let next = path.with_extension("next");
    let mut file = File::create(&next)?;
    file.write_all(content)?;
    file.sync_all()?;
    fs::rename(&next, path)?;
    path.parent()
        .map_or(Ok(()), |dir| File::open(dir)?.sync_all())
}

// A kill between writing the next file and the rename leaves the only copy of a new sign-in in the
// next file. A half written one does not parse.
fn adopt(path: &Path) -> io::Result<()> {
    let next = path.with_extension("next");
    match fs::read(&next) {
        Ok(content) if serde_json::from_slice::<Config>(&content).is_ok() => {
            fs::rename(&next, path)
        }
        Ok(_) | Err(_) => Ok(()),
    }
}

impl Credentials {
    pub(crate) fn open(dir: &Path) -> io::Result<Self> {
        let path = dir.join("accounts.json");
        adopt(&path)?;
        let config = serde_json::from_slice(&fs::read(&path)?)?;
        Ok(Self {
            path,
            config: Mutex::new(config),
        })
    }

    pub(crate) fn keys(&self) -> (String, String) {
        let config = locked(&self.config);
        (config.client_key.clone(), config.claude_code_key.clone())
    }

    pub(crate) fn logins(&self) -> Vec<Login> {
        locked(&self.config).accounts.clone()
    }

    pub(crate) fn login(&self, index: usize) -> Option<Login> {
        locked(&self.config).accounts.get(index).cloned()
    }

    pub(crate) fn renewed(&self, index: usize, login: Login) -> io::Result<()> {
        let mut config = locked(&self.config);
        if let Some(slot) = config.accounts.get_mut(index) {
            *slot = login;
        }
        replace(&self.path, &serde_json::to_vec_pretty(&*config)?)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub(crate) struct Conversation {
    pub(crate) account: String,
    #[serde(default)]
    pub(crate) sealed_from: usize,
    pub(crate) used: i64,
    // This account called the last question invalid; the next one goes elsewhere if it can.
    #[serde(default)]
    pub(crate) refused: bool,
}

#[derive(Deserialize, Serialize)]
struct Line {
    id: String,
    #[serde(flatten)]
    conversation: Conversation,
}

#[derive(Debug)]
pub(crate) struct Conversations {
    known: Mutex<(HashMap<String, Conversation>, File)>,
}

impl Conversations {
    pub(crate) fn open(dir: &Path, now: i64) -> io::Result<Self> {
        let path = dir.join("conversations.jsonl");
        let text = fs::read_to_string(&path).or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Ok(String::new())
            } else {
                Err(error)
            }
        })?;
        let mut known = HashMap::new();
        // A line cut off by a crash is skipped.
        for line in text
            .lines()
            .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        {
            known.insert(line.id, line.conversation);
        }
        known.retain(|_, c: &mut Conversation| c.used > now - KEPT);
        let mut compact = Vec::new();
        for (id, conversation) in &known {
            serde_json::to_writer(
                &mut compact,
                &Line {
                    id: id.clone(),
                    conversation: conversation.clone(),
                },
            )?;
            compact.push(b'\n');
        }
        replace(&path, &compact)?;
        let file = OpenOptions::new().append(true).open(&path)?;
        Ok(Self {
            known: Mutex::new((known, file)),
        })
    }

    pub(crate) fn get(&self, id: &str) -> Option<Conversation> {
        locked(&self.known).0.get(id).cloned()
    }

    pub(crate) fn put(&self, id: &str, conversation: Conversation) -> io::Result<()> {
        let mut known = locked(&self.known);
        let unchanged = known.0.get(id).is_some_and(|old| {
            old.account == conversation.account
                && old.sealed_from == conversation.sealed_from
                && old.refused == conversation.refused
                && conversation.used - old.used < TOUCH
        });
        if unchanged {
            return Ok(());
        }
        let mut line = serde_json::to_vec(&Line {
            id: id.to_owned(),
            conversation: conversation.clone(),
        })?;
        line.push(b'\n');
        known.0.insert(id.to_owned(), conversation);
        known.1.write_all(&line)
    }
}

#[derive(Deserialize, Serialize)]
struct Kept {
    account: String,
    model: Option<String>,
    until: i64,
    why: Why,
    times: u32,
}

// What is out and still true after a restart: limits with a time and refused sign-ins.
#[derive(Debug)]
pub(crate) struct Lasting {
    path: PathBuf,
    written: Mutex<Vec<u8>>,
}

impl Lasting {
    pub(crate) fn open(dir: &Path, logins: &[Login], now: i64) -> (Self, Vec<Out>) {
        let path = dir.join("outs.json");
        let written = fs::read(&path).unwrap_or_default();
        let kept: Vec<Kept> = serde_json::from_slice(&written).unwrap_or_default();
        let outs = kept
            .into_iter()
            .filter(|k| k.until > now)
            .filter_map(|k| {
                Some(Out {
                    account: logins.iter().position(|l| l.name == k.account)?,
                    model: k.model,
                    until: k.until,
                    why: k.why,
                    lasting: true,
                    times: k.times,
                    since: 0,
                    probed: now,
                    probes: 0,
                })
            })
            .collect();
        let lasting = Self {
            path,
            written: Mutex::new(written),
        };
        (lasting, outs)
    }

    pub(crate) fn write(&self, outs: &[Out], logins: &[Login]) -> io::Result<()> {
        let kept: Vec<Kept> = outs
            .iter()
            .filter(|out| out.lasting)
            .filter_map(|out| {
                Some(Kept {
                    account: logins.get(out.account)?.name.clone(),
                    model: out.model.clone(),
                    until: out.until,
                    why: out.why,
                    times: out.times,
                })
            })
            .collect();
        let content = serde_json::to_vec(&kept)?;
        let mut written = locked(&self.written);
        if *written == content || (written.is_empty() && kept.is_empty()) {
            return Ok(());
        }
        replace(&self.path, &content)?;
        *written = content;
        Ok(())
    }
}
