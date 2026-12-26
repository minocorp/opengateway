use std::fmt;

use crate::id::AccountId;
use crate::provider::{Kind, Scope, Usage};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Account {
    pub(crate) id: AccountId,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) secret: Secret,
    pub(crate) state: State,
    pub(crate) blocks: Vec<Block>,
    pub(crate) usage: Option<Usage>,
    pub(crate) usage_at: Option<i64>,
    pub(crate) usage_error: Option<String>,
    pub(crate) usage_error_at: Option<i64>,
    pub(crate) created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    Active,
    Inactive { reason: String },
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) scope: Scope,
    pub(crate) reset_at: Option<i64>,
    pub(crate) reason: Option<String>,
    pub(crate) created_at: i64,
}

impl Block {
    pub(crate) fn is_active(&self, now: i64) -> bool {
        self.reset_at.is_none_or(|reset_at| reset_at > now)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Secret {
    Oauth {
        access: String,
        refresh: String,
        expires_at: i64,
        account_id: Option<String>,
        client_id: Option<String>,
    },
    Token {
        token: String,
        expires_at: Option<i64>,
    },
    Key {
        key: String,
    },
    Devin {
        api_key: String,
        user_jwt: String,
        expires_at: i64,
        server_url: Option<String>,
    },
    Copilot {
        oauth_token: String,
        token: String,
        expires_at: i64,
        api_url: Option<String>,
    },
    Cloudflare {
        account_id: String,
        token: String,
    },
    Custom {
        url: String,
        api: String,
        key: Option<String>,
    },
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Oauth { .. } => "Secret::Oauth(..)",
            Self::Token { .. } => "Secret::Token(..)",
            Self::Key { .. } => "Secret::Key(..)",
            Self::Devin { .. } => "Secret::Devin(..)",
            Self::Copilot { .. } => "Secret::Copilot(..)",
            Self::Cloudflare { .. } => "Secret::Cloudflare(..)",
            Self::Custom { .. } => "Secret::Custom(..)",
        })
    }
}

impl Secret {
    pub(crate) fn bearer(&self) -> &str {
        match self {
            Self::Oauth { access, .. } => access,
            Self::Token { token, .. }
            | Self::Copilot { token, .. }
            | Self::Cloudflare { token, .. } => token,
            Self::Key { key } => key,
            Self::Devin { api_key, .. } => api_key,
            Self::Custom { key, .. } => key.as_deref().unwrap_or_default(),
        }
    }

    pub(crate) fn account_id(&self) -> Option<&str> {
        match self {
            Self::Oauth { account_id, .. } => account_id.as_deref(),
            Self::Cloudflare { account_id, .. } => Some(account_id.as_str()),
            Self::Token { .. }
            | Self::Key { .. }
            | Self::Devin { .. }
            | Self::Copilot { .. }
            | Self::Custom { .. } => None,
        }
    }

    pub(crate) fn expires_at(&self) -> Option<i64> {
        match self {
            Self::Oauth { expires_at, .. }
            | Self::Devin { expires_at, .. }
            | Self::Copilot { expires_at, .. } => Some(*expires_at),
            Self::Token { expires_at, .. } => *expires_at,
            Self::Key { .. } | Self::Cloudflare { .. } | Self::Custom { .. } => None,
        }
    }
}

impl Account {
    pub(crate) fn active_blocks(&self, now: i64) -> impl Iterator<Item = &Block> {
        self.blocks.iter().filter(move |block| block.is_active(now))
    }

    pub(crate) fn is_usable_for(&self, model: &str, now: i64) -> bool {
        match &self.state {
            State::Inactive { .. } | State::Disabled => false,
            State::Active => !self
                .active_blocks(now)
                .any(|block| block.scope.covers(model)),
        }
    }

    pub(crate) fn primary_block(&self, now: i64) -> Option<&Block> {
        self.active_blocks(now).min_by(|a, b| {
            let scope_rank = |scope: &Scope| match scope {
                Scope::Account => 0_u8,
                Scope::Family(_) => 1,
            };
            let reset_rank = |reset: Option<i64>| match reset {
                None => (0_u8, 0_i64),
                Some(at) => (1, at),
            };
            scope_rank(&a.scope)
                .cmp(&scope_rank(&b.scope))
                .then_with(|| reset_rank(a.reset_at).cmp(&reset_rank(b.reset_at)))
        })
    }

    pub(crate) fn earliest_block_reset(&self, now: i64) -> Option<i64> {
        self.active_blocks(now)
            .filter_map(|block| block.reset_at)
            .min()
    }

    pub(crate) fn last_reset(&self) -> Option<i64> {
        self.usage.as_ref().and_then(Usage::earliest_reset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Method, Provider};

    fn account(blocks: Vec<Block>) -> Account {
        Account {
            id: AccountId::from_stored("acc_test".to_owned()),
            name: "a".to_owned(),
            kind: Kind::new(Provider::Anthropic, Method::Oauth).unwrap(),
            secret: Secret::Key {
                key: "k".to_owned(),
            },
            state: State::Active,
            blocks,
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        }
    }

    #[test]
    fn blocked_family_only_covers_that_family() {
        let a = account(vec![Block {
            scope: Scope::Family("opus".to_owned()),
            reset_at: Some(100),
            reason: None,
            created_at: 0,
        }]);
        assert!(!a.is_usable_for("claude-opus-5-5", 50));
        assert!(a.is_usable_for("claude-sonnet-5-5", 50));
        assert!(a.is_usable_for("claude-opus-5-5", 100));
    }

    #[test]
    fn multiple_family_blocks_and_untimed_blocks_work_independently() {
        let a = account(vec![
            Block {
                scope: Scope::Family("opus".to_owned()),
                reset_at: Some(100),
                reason: None,
                created_at: 0,
            },
            Block {
                scope: Scope::Family("sonnet".to_owned()),
                reset_at: Some(200),
                reason: None,
                created_at: 0,
            },
        ]);
        assert!(!a.is_usable_for("claude-opus-5-5", 50));
        assert!(!a.is_usable_for("claude-sonnet-5-5", 50));
        assert!(a.is_usable_for("claude-haiku-5-5", 50));
        assert!(a.is_usable_for("claude-opus-5-5", 120));
        assert!(!a.is_usable_for("claude-sonnet-5-5", 120));

        let untimed = account(vec![Block {
            scope: Scope::Account,
            reset_at: None,
            reason: Some("quota".to_owned()),
            created_at: 0,
        }]);
        assert!(!untimed.is_usable_for("claude-opus-5-5", i64::MAX));
    }

    #[test]
    fn debug_hides_secret_values() {
        let secret = Secret::Key {
            key: "sk-secret".to_owned(),
        };
        assert!(!format!("{secret:?}").contains("sk-secret"));
        let copilot = Secret::Copilot {
            oauth_token: "ghu_secret".to_owned(),
            token: "tid=secret".to_owned(),
            expires_at: 100,
            api_url: None,
        };
        let rendered = format!("{copilot:?}");
        assert!(!rendered.contains("ghu_secret"));
        assert!(!rendered.contains("tid=secret"));
    }
}
