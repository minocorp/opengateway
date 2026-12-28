use std::cmp::Ordering;

use proto::decision::{DecisionApi, DecisionDialect, DecisionFeatures, DecisionRejection};
use proto::features::{Feature, Features};
use proto::ir::Effort;

use crate::account::{Account, Secret, State};
use crate::catalog::Catalog;
use crate::id::AccountId;
use crate::provider::Billing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BillingFilter {
    Any,
    Sub,
    Api,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ModelSpec<'a> {
    pub(crate) id: &'a str,
    pub(crate) effort: Option<Effort>,
    pub(crate) billing: BillingFilter,
}

pub(crate) fn parse_model(name: &str) -> ModelSpec<'_> {
    let (rest, billing) = if let Some(model) = name.strip_suffix(":sub") {
        (model, BillingFilter::Sub)
    } else if let Some(model) = name.strip_suffix(":api") {
        (model, BillingFilter::Api)
    } else {
        (name, BillingFilter::Any)
    };
    let (id, effort) = match rest.rsplit_once(':') {
        Some((prefix, suffix)) if !prefix.is_empty() => match Effort::parse(suffix) {
            Some(effort) => (prefix, Some(effort)),
            None => (rest, None),
        },
        Some(_) | None => (rest, None),
    };
    ModelSpec {
        id,
        effort,
        billing,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reason {
    Reused,
    New,
    Moved { from: AccountId },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) account: AccountId,
    pub(crate) reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoCandidate {
    UnknownModel,
    Limited { reset_at: Option<i64> },
    Unavailable,
    Unsupported(Feature),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Query<'a> {
    pub(crate) model: &'a str,
    pub(crate) billing: BillingFilter,
    pub(crate) features: &'a Features,
    pub(crate) pinned: Option<&'a AccountId>,
    pub(crate) required_account: Option<&'a AccountId>,
    pub(crate) skip: &'a [AccountId],
    pub(crate) now: i64,
}

pub(crate) fn select(
    query: Query<'_>,
    accounts: &[Account],
    catalog: &Catalog,
) -> Result<Choice, NoCandidate> {
    let serving: Vec<&Account> = accounts
        .iter()
        .filter(|a| {
            query
                .required_account
                .is_none_or(|required| &a.id == required)
        })
        .filter(|a| {
            catalog
                .get(&a.id, query.model)
                .is_some_and(|caps| !caps.is_decision())
        })
        .filter(|a| billing_allows(query.billing, a.kind.billing()))
        .collect();
    if serving.is_empty() {
        return Err(NoCandidate::UnknownModel);
    }
    let usable: Vec<&Account> = serving
        .iter()
        .copied()
        .filter(|a| a.is_usable_for(query.model, query.now))
        .filter(|a| !query.skip.contains(&a.id))
        .collect();
    if usable.is_empty() {
        let limited = serving
            .iter()
            .any(|a| matches!(a.state, State::Active) && !a.is_usable_for(query.model, query.now));
        return Err(if limited {
            NoCandidate::Limited {
                reset_at: earliest_block_reset(&serving, query.now),
            }
        } else {
            NoCandidate::Unavailable
        });
    }
    let mut capable: Vec<&Account> = usable
        .iter()
        .copied()
        .filter(|a| unsupported(query.features, catalog, a, query.model).is_none())
        .collect();
    if capable.is_empty() {
        capable = usable
            .iter()
            .copied()
            .filter(|a| unsupported_hard(query.features, catalog, a, query.model).is_none())
            .collect();
    }
    if capable.is_empty() {
        let feature = usable
            .iter()
            .find_map(|a| unsupported_hard(query.features, catalog, a, query.model));
        return Err(feature.map_or(NoCandidate::UnknownModel, NoCandidate::Unsupported));
    }
    if let Some(pinned) = query.pinned
        && capable.iter().any(|a| &a.id == pinned)
    {
        return Ok(Choice {
            account: pinned.clone(),
            reason: Reason::Reused,
        });
    }
    capable.sort_by(|a, b| order(a, b));
    let account = capable
        .first()
        .map(|a| a.id.clone())
        .ok_or(NoCandidate::UnknownModel)?;
    let reason = match query.pinned {
        Some(from) => Reason::Moved { from: from.clone() },
        None => Reason::New,
    };
    Ok(Choice { account, reason })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecisionNoCandidate {
    UnknownModel,
    Limited { reset_at: Option<i64> },
    Unavailable,
    Unsupported(DecisionRejection),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DecisionQuery<'a> {
    pub(crate) model: &'a str,
    pub(crate) api: DecisionApi,
    pub(crate) billing: BillingFilter,
    pub(crate) features: &'a DecisionFeatures,
    pub(crate) pinned: Option<&'a AccountId>,
    pub(crate) skip: &'a [AccountId],
    pub(crate) now: i64,
}

pub(crate) fn decision_dialect_for(
    account: &Account,
    client: DecisionApi,
) -> Option<DecisionDialect> {
    if let Secret::Custom { api, .. } = &account.secret {
        return DecisionDialect::parse_custom(api);
    }
    let dialects = account.kind.decision_dialects();
    let preferred = client.dialect();
    if dialects.contains(&preferred) {
        Some(preferred)
    } else {
        dialects.first().copied()
    }
}

pub(crate) fn select_decision(
    query: DecisionQuery<'_>,
    accounts: &[Account],
    catalog: &Catalog,
) -> Result<Choice, DecisionNoCandidate> {
    let serving: Vec<&Account> = accounts
        .iter()
        .filter(|a| decision_dialect_for(a, query.api).is_some())
        .filter(|a| {
            catalog
                .get(&a.id, query.model)
                .is_some_and(crate::catalog::Capabilities::is_decision)
        })
        .filter(|a| billing_allows(query.billing, a.kind.billing()))
        .collect();
    if serving.is_empty() {
        return Err(DecisionNoCandidate::UnknownModel);
    }
    let usable: Vec<&Account> = serving
        .iter()
        .copied()
        .filter(|a| a.is_usable_for(query.model, query.now))
        .filter(|a| !query.skip.contains(&a.id))
        .collect();
    if usable.is_empty() {
        let limited = serving
            .iter()
            .any(|a| matches!(a.state, State::Active) && !a.is_usable_for(query.model, query.now));
        return Err(if limited {
            DecisionNoCandidate::Limited {
                reset_at: earliest_block_reset(&serving, query.now),
            }
        } else {
            DecisionNoCandidate::Unavailable
        });
    }
    let mut capable: Vec<&Account> = usable
        .iter()
        .copied()
        .filter(|a| {
            let Some(dialect) = decision_dialect_for(a, query.api) else {
                return false;
            };
            catalog.get(&a.id, query.model).is_some_and(|c| {
                c.unsupported_decision_hard(query.features, dialect)
                    .is_none()
            })
        })
        .collect();
    if capable.is_empty() {
        let rejection = usable.iter().find_map(|a| {
            let dialect = decision_dialect_for(a, query.api)?;
            catalog
                .get(&a.id, query.model)?
                .unsupported_decision_hard(query.features, dialect)
        });
        return Err(rejection.map_or(
            DecisionNoCandidate::UnknownModel,
            DecisionNoCandidate::Unsupported,
        ));
    }
    if let Some(pinned) = query.pinned
        && capable.iter().any(|a| &a.id == pinned)
    {
        return Ok(Choice {
            account: pinned.clone(),
            reason: Reason::Reused,
        });
    }
    capable.sort_by(|a, b| order(a, b));
    let account = capable
        .first()
        .map(|a| a.id.clone())
        .ok_or(DecisionNoCandidate::UnknownModel)?;
    let reason = match query.pinned {
        Some(from) => Reason::Moved { from: from.clone() },
        None => Reason::New,
    };
    Ok(Choice { account, reason })
}

pub(crate) fn order(a: &Account, b: &Account) -> Ordering {
    a.kind
        .billing()
        .cmp(&b.kind.billing())
        .then_with(|| match (a.last_reset(), b.last_reset()) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        })
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
}

fn billing_allows(filter: BillingFilter, billing: Billing) -> bool {
    match filter {
        BillingFilter::Any => true,
        BillingFilter::Sub => billing == Billing::Sub,
        BillingFilter::Api => billing == Billing::Api,
    }
}

fn unsupported(
    features: &Features,
    catalog: &Catalog,
    account: &Account,
    model: &str,
) -> Option<Feature> {
    catalog
        .get(&account.id, model)?
        .unsupported_feature(features)
}

fn unsupported_hard(
    features: &Features,
    catalog: &Catalog,
    account: &Account,
    model: &str,
) -> Option<Feature> {
    catalog
        .get(&account.id, model)?
        .unsupported_hard_feature(features)
}

fn earliest_block_reset(accounts: &[&Account], now: i64) -> Option<i64> {
    accounts
        .iter()
        .filter_map(|a| a.earliest_block_reset(now))
        .min()
}

#[cfg(test)]
mod tests {
    use proto::ir::Effort;

    use super::*;
    use crate::account::{Block, Secret, State};
    use crate::catalog::Capabilities;
    use crate::provider::{Kind, Method, Provider, Scope, Usage, Window};

    fn id(name: &str) -> AccountId {
        AccountId::from_stored(format!("acc_{name}"))
    }

    fn account(name: &str, method: Method, reset: Option<i64>, created_at: i64) -> Account {
        let provider = match method {
            Method::Siwc | Method::Codex => Provider::OpenAi,
            Method::Token => Provider::Devin,
            Method::Oauth | Method::SetupToken | Method::Plan | Method::Key | Method::Custom => {
                Provider::Anthropic
            }
        };
        Account {
            id: id(name),
            name: name.to_owned(),
            kind: Kind::new(provider, method).unwrap(),
            secret: Secret::Key { key: String::new() },
            state: State::Active,
            blocks: Vec::new(),
            usage: reset.map(|reset_at| Usage {
                windows: vec![Window {
                    label: "5h".to_owned(),
                    used: 0.5,
                    reset_at: Some(reset_at),
                }],
            }),
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at,
        }
    }

    fn catalog(accounts: &[Account], model: &str) -> Catalog {
        let mut catalog = Catalog::default();
        for a in accounts {
            catalog.insert(&a.id, model, Capabilities::default());
        }
        catalog
    }

    fn query<'a>(
        features: &'a Features,
        pinned: Option<&'a AccountId>,
        skip: &'a [AccountId],
    ) -> Query<'a> {
        Query {
            model: "m",
            billing: BillingFilter::Any,
            features,
            pinned,
            required_account: None,
            skip,
            now: 0,
        }
    }

    #[test]
    fn parses_effort_and_billing_qualifiers_only_at_the_end() {
        assert_eq!(
            parse_model("gpt:api"),
            ModelSpec {
                id: "gpt",
                effort: None,
                billing: BillingFilter::Api
            }
        );
        assert_eq!(
            parse_model("qwen3:32b"),
            ModelSpec {
                id: "qwen3:32b",
                effort: None,
                billing: BillingFilter::Any
            }
        );
        assert_eq!(
            parse_model("qwen3:32b:sub"),
            ModelSpec {
                id: "qwen3:32b",
                effort: None,
                billing: BillingFilter::Sub
            }
        );
        assert_eq!(
            parse_model("gpt-6.1-sol:high"),
            ModelSpec {
                id: "gpt-6.1-sol",
                effort: Some(Effort::High),
                billing: BillingFilter::Any
            }
        );
        assert_eq!(
            parse_model("qwen3:32b:xhigh:sub"),
            ModelSpec {
                id: "qwen3:32b",
                effort: Some(Effort::Xhigh),
                billing: BillingFilter::Sub
            }
        );
    }

    #[test]
    fn prefers_sub_then_earliest_reset_then_registration() {
        let accounts = vec![
            account("api", Method::Key, Some(1), 0),
            account("late", Method::Oauth, Some(900), 1),
            account("unknown", Method::Oauth, None, 2),
            account("soon", Method::Oauth, Some(100), 3),
        ];
        let features = Features::default();
        let choice = select(
            query(&features, None, &[]),
            &accounts,
            &catalog(&accounts, "m"),
        )
        .unwrap();
        assert_eq!(choice.account, id("soon"));
        assert_eq!(choice.reason, Reason::New);
    }

    #[test]
    fn keeps_pinned_account_while_usable() {
        let accounts = vec![
            account("soon", Method::Oauth, Some(100), 0),
            account("pinned", Method::Oauth, Some(900), 1),
        ];
        let features = Features::default();
        let pinned = id("pinned");
        let choice = select(
            query(&features, Some(&pinned), &[]),
            &accounts,
            &catalog(&accounts, "m"),
        )
        .unwrap();
        assert_eq!(choice.reason, Reason::Reused);
    }

    #[test]
    fn moves_when_pinned_account_is_skipped() {
        let accounts = vec![
            account("pinned", Method::Oauth, Some(100), 0),
            account("other", Method::Oauth, Some(900), 1),
        ];
        let features = Features::default();
        let pinned = id("pinned");
        let skip = vec![pinned.clone()];
        let choice = select(
            query(&features, Some(&pinned), &skip),
            &accounts,
            &catalog(&accounts, "m"),
        )
        .unwrap();
        assert_eq!(choice.account, id("other"));
        assert_eq!(choice.reason, Reason::Moved { from: pinned });
    }

    #[test]
    fn reports_earliest_reset_when_all_blocked() {
        let mut a = account("a", Method::Oauth, None, 0);
        a.blocks.push(Block {
            scope: Scope::Account,
            reset_at: Some(500),
            reason: None,
            created_at: 0,
        });
        let mut b = account("b", Method::Oauth, None, 1);
        b.blocks.push(Block {
            scope: Scope::Account,
            reset_at: Some(300),
            reason: None,
            created_at: 0,
        });
        let accounts = vec![a, b];
        let features = Features::default();
        let err = select(
            query(&features, None, &[]),
            &accounts,
            &catalog(&accounts, "m"),
        )
        .unwrap_err();
        assert_eq!(
            err,
            NoCandidate::Limited {
                reset_at: Some(300)
            }
        );
    }

    #[test]
    fn reports_unavailable_when_every_serving_account_is_inactive() {
        let mut a = account("a", Method::Oauth, None, 0);
        a.state = State::Inactive {
            reason: "refresh failed".to_owned(),
        };
        let accounts = vec![a];
        let features = Features::default();
        let err = select(
            query(&features, None, &[]),
            &accounts,
            &catalog(&accounts, "m"),
        )
        .unwrap_err();
        assert_eq!(err, NoCandidate::Unavailable);
    }

    #[test]
    fn skips_disabled_accounts_and_reports_unavailable_when_none_remain() {
        let mut a = account("a", Method::Oauth, Some(1), 0);
        a.state = State::Disabled;
        let b = account("b", Method::Oauth, Some(50), 1);
        let features = Features::default();

        let both = vec![a.clone(), b.clone()];
        let choice = select(
            query(&features, Some(&a.id), &[]),
            &both,
            &catalog(&both, "m"),
        )
        .unwrap();
        assert_eq!(choice.account, b.id);

        let only = vec![a];
        let err = select(query(&features, None, &[]), &only, &catalog(&only, "m")).unwrap_err();
        assert_eq!(err, NoCandidate::Unavailable);
    }

    #[test]
    fn filters_accounts_known_not_to_support_a_feature() {
        let accounts = vec![
            account("siwc", Method::Siwc, Some(1), 0),
            account("codex", Method::Codex, Some(2), 1),
        ];
        let mut catalog = catalog(&accounts, "m");
        catalog.insert(
            &id("siwc"),
            "m",
            Capabilities {
                unsupported: vec!["max_output_tokens".to_owned()],
                ..Capabilities::default()
            },
        );
        let mut features = Features::default();
        features.insert(Feature::MaxOutputTokens);
        let choice = select(query(&features, None, &[]), &accounts, &catalog).unwrap();
        assert_eq!(choice.account, id("codex"));
    }

    #[test]
    fn reports_unsupported_hard_feature_when_nobody_supports_it() {
        let accounts = vec![account("a", Method::Oauth, None, 0)];
        let mut catalog = Catalog::default();
        catalog.insert(
            &id("a"),
            "m",
            Capabilities {
                image: Some(false),
                ..Capabilities::default()
            },
        );
        let mut features = Features::default();
        features.insert(Feature::ImageInput);
        let err = select(query(&features, None, &[]), &accounts, &catalog).unwrap_err();
        assert_eq!(err, NoCandidate::Unsupported(Feature::ImageInput));
    }

    #[test]
    fn falls_back_to_adaptable_account_when_no_native_account_exists() {
        let accounts = vec![account("a", Method::Oauth, None, 0)];
        let mut catalog = Catalog::default();
        catalog.insert(
            &id("a"),
            "m",
            Capabilities {
                efforts: Some(vec!["low".to_owned()]),
                ..Capabilities::default()
            },
        );
        let mut features = Features::default();
        features.insert(Feature::Effort(Effort::Xhigh));
        let choice = select(query(&features, None, &[]), &accounts, &catalog).unwrap();
        assert_eq!(choice.account, id("a"));
    }

    #[test]
    fn routes_around_variant_account_missing_effort_fast_combination() {
        use crate::catalog::{Lane, Route};

        let accounts = vec![
            account("devin", Method::Token, Some(10), 0),
            account("codex", Method::Codex, Some(20), 1),
        ];
        let mut catalog = Catalog::default();
        catalog.insert(
            &id("devin"),
            "m",
            Capabilities {
                efforts: Some(vec!["low".into(), "high".into()]),
                fast: Some(true),
                route: Route::Variants {
                    default: Some("m-high".into()),
                    lanes: vec![
                        Lane {
                            effort: Some(Effort::Low),
                            fast: false,
                            thinking: true,
                            model: "m-low".into(),
                        },
                        Lane {
                            effort: Some(Effort::High),
                            fast: true,
                            thinking: true,
                            model: "m-high-fast".into(),
                        },
                    ],
                },
                ..Capabilities::default()
            },
        );
        catalog.insert(
            &id("codex"),
            "m",
            Capabilities {
                efforts: Some(vec!["low".into(), "high".into()]),
                fast: Some(true),
                ..Capabilities::default()
            },
        );

        let mut features = Features::default();
        features.insert(Feature::Effort(Effort::Low));
        features.insert(Feature::Fast);
        let choice = select(query(&features, None, &[]), &accounts, &catalog).unwrap();
        assert_eq!(choice.account, id("codex"));
    }

    #[test]
    fn suffix_restricts_billing() {
        let accounts = vec![
            account("sub", Method::Oauth, Some(1), 0),
            account("api", Method::Key, Some(1), 1),
        ];
        let features = Features::default();
        let q = Query {
            billing: BillingFilter::Api,
            ..query(&features, None, &[])
        };
        assert_eq!(
            select(q, &accounts, &catalog(&accounts, "m"))
                .unwrap()
                .account,
            id("api")
        );
    }
}
