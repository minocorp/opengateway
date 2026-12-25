use std::sync::Arc;

use super::*;
use crate::book::{
    Account, Answer, Computer, Day, PaidUse, Role, Secret, Share, Shares, SignIn, View,
};
use crate::words::computers::doing;
use crate::words::history::entries;
use crate::words::rows::accounts;

// Friday, 25 December 2026, 01:34 in Seoul.
const NOW: i64 = 1_798_130_040_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

fn account(id: AccountId, name: &str, kind: Kind) -> Seen {
    Seen {
        account: Arc::new(Account {
            id,
            name: name.to_owned(),
            kind,
            sign_in: SignIn {
                token: Secret::new("t"),
                refresh: None,
                expires_at: None,
                identity: None,
            },
            other: None,
            paused: false,
        }),
        shares: None,
        outs: Vec::new(),
    }
}

fn out(account: AccountId, why: Why, since: i64, until: i64) -> Out {
    Out {
        account,
        model: None,
        until,
        why,
        time_is_named: why == Why::Limit,
        window_minutes: (why == Why::Limit).then_some(300),
        since,
        times: 0,
        knocked_at: since,
        knocks: 0,
    }
}

fn agent(program: &str, account: AccountId, doing: Doing) -> Working {
    let model = if program == "Codex" {
        "gpt-6.1-sol"
    } else {
        "claude-opus-5-6"
    };
    Working {
        computer: "macbook".to_owned(),
        program: program.to_owned(),
        model: model.to_owned(),
        account: Some(account),
        doing,
        at: NOW - MINUTE,
    }
}

// Two Claude plans, a ChatGPT plan and a paid key, with one computer and agents at work.
fn facts() -> Facts {
    let computer = Computer {
        id: 1,
        name: "macbook".to_owned(),
        role: Role::Computer,
        key_hash: [0; 32],
        zone: None,
    };
    Facts {
        view: View {
            now: NOW,
            accounts: vec![
                account(1, "A", Kind::ClaudePlan),
                account(2, "B", Kind::ClaudePlan),
                account(3, "C", Kind::ChatGptPlan),
                account(4, "P", Kind::AnthropicKey),
            ],
            computers: vec![computer],
            working: vec![
                agent("Claude Code", 2, Doing::Thinking),
                agent("Codex", 3, Doing::Asking),
            ],
            address: None,
        },
        clock: Clock::new(NOW, Some("Asia/Seoul")),
        today: Day {
            questions: 312,
            moved: 5,
            failed: 0,
        },
        yesterday: Day::default(),
        recent: Vec::new(),
        happened: Vec::new(),
        paid: Vec::new(),
    }
}

fn keep_out(facts: &mut Facts, id: AccountId, why: Why, since: i64, until: i64) {
    let seen = facts.view.accounts.iter_mut().find(|s| s.account.id == id);
    seen.unwrap().outs.push(out(id, why, since, until));
}

fn use_up(facts: &mut Facts, id: AccountId, until: i64) {
    keep_out(facts, id, Why::Limit, NOW - MINUTE, until);
}

// The vendor refuses an account as a whole, with these words.
fn refuse(facts: &mut Facts, id: AccountId, at: i64, words: &str) {
    keep_out(facts, id, Why::Refused, at, NOW + MINUTE);
    facts.happened.push(Happened {
        at,
        event: Event::WentOut {
            account: facts.view.label(id).unwrap(),
            reason: crate::book::Reason {
                why: Why::Refused,
                window_minutes: None,
            },
            model: None,
            until: None,
            words: Some(words.to_owned()),
        },
        agents: Vec::new(),
        went_on_at: None,
    });
}

fn answered(at: i64, account: &str) -> Answer {
    Answer {
        at,
        computer: "macbook".to_owned(),
        program: "Codex".to_owned(),
        conversation: None,
        asked: "gpt-6.1-sol".to_owned(),
        answered: None,
        account: account.to_owned(),
        ms: 1,
        left: None,
    }
}

fn moved(facts: &mut Facts, from: &str, why: Why, to: &str) {
    facts.happened.push(Happened {
        at: NOW - 4 * MINUTE,
        event: Event::WentOut {
            account: from.to_owned(),
            reason: crate::book::Reason {
                why,
                window_minutes: Some(300),
            },
            model: None,
            until: None,
            words: None,
        },
        agents: vec![crate::book::Agent {
            conversation: "c".to_owned(),
            program: "Claude Code".to_owned(),
            account: Some(to.to_owned()),
            until: None,
        }],
        went_on_at: None,
    });
}

fn said(headline: &Headline) -> (String, Vec<String>) {
    let lines = headline.lines.iter().map(ToString::to_string).collect();
    (headline.said(), lines)
}

fn assert_says(facts: &Facts, title: &str, lines: &[&str]) {
    let (found, under) = said(&headline(facts));
    assert_eq!(found, title);
    assert_eq!(under, lines);
}

#[test]
fn everything_runs_and_says_who_took_over() {
    let mut facts = facts();
    use_up(&mut facts, 1, NOW + 119 * MINUTE);
    moved(&mut facts, "Claude A", Why::Limit, "Claude B");
    assert_says(
        &facts,
        "Everything is running.",
        &[
            "2 agents are working. Nothing needs you.",
            "Claude A is used up. Its work went on with Claude B.",
        ],
    );
    assert_eq!(
        today(&facts).unwrap(),
        "Today 312 requests were answered, 5 of them after a change of account. None failed."
    );
}

#[test]
fn heirs_stand_in_the_order_of_those_they_took_over_from() {
    let mut facts = facts();
    facts.view.accounts.push(account(5, "D", Kind::ChatGptPlan));
    use_up(&mut facts, 1, NOW + HOUR);
    use_up(&mut facts, 5, NOW + HOUR);
    moved(&mut facts, "ChatGPT D", Why::Limit, "ChatGPT C");
    moved(&mut facts, "Claude A", Why::Limit, "Claude B");
    assert_eq!(
        said(&headline(&facts)).1[1],
        "Claude A and ChatGPT D are used up. Their work went on with Claude B and ChatGPT C."
    );
}

#[test]
fn nothing_is_said_to_have_moved_without_a_record() {
    let mut facts = facts();
    use_up(&mut facts, 1, NOW + HOUR);
    assert_eq!(said(&headline(&facts)).1[1], "Claude A is used up.");
}

#[test]
fn nobody_asks() {
    let mut facts = facts();
    facts.view.working.clear();
    facts.recent.push(answered(NOW - 54 * MINUTE, "ChatGPT C"));
    assert_says(
        &facts,
        "Ready.",
        &["No agent is working. Last answer 00:40."],
    );
}

#[test]
fn a_lost_sign_in_is_the_one_thing_to_do() {
    let mut facts = facts();
    keep_out(
        &mut facts,
        2,
        Why::SignIn,
        NOW - 4 * MINUTE,
        NOW - 3 * MINUTE,
    );
    moved(&mut facts, "Claude B", Why::SignIn, "Claude A");
    assert_says(
        &facts,
        "Everything is running. One thing to do: sign\u{a0}in to Claude B again.",
        &["Anthropic refused the sign-in of Claude B at 01:30. Its work went on with Claude A."],
    );
    assert_eq!(
        headline(&facts).action,
        Action::SignIn(2, "Sign in to Claude B again".to_owned())
    );
}

#[test]
fn a_refused_account_is_named_with_the_vendors_words() {
    let mut facts = facts();
    refuse(
        &mut facts,
        2,
        NOW - 4 * MINUTE,
        "This organization has been disabled.",
    );
    assert_says(
        &facts,
        "Everything is running. Anthropic refuses Claude B.",
        &[
            "Anthropic refused Claude B at 01:30: \u{201c}This organization has been \
             disabled.\u{201d}",
        ],
    );
    assert_eq!(
        headline(&facts).action,
        Action::SignIn(2, "Sign in to Claude B again".to_owned())
    );
    let row = &accounts(&facts).plans[1];
    assert_eq!(row.status, "Refused since 01:30");
    assert_eq!(
        row.about,
        ["Anthropic\u{2019}s words: \u{201c}This organization has been disabled.\u{201d}"]
    );
}

#[test]
fn a_lost_sign_in_comes_before_a_refused_account_and_both_are_told() {
    let mut facts = facts();
    refuse(
        &mut facts,
        1,
        NOW - 4 * MINUTE,
        "This organization has been disabled.",
    );
    keep_out(&mut facts, 2, Why::SignIn, NOW - 3 * MINUTE, NOW);
    let (title, lines) = said(&headline(&facts));
    assert_eq!(
        title,
        "Running on ChatGPT. One thing to do: sign\u{a0}in to Claude B again."
    );
    assert_eq!(
        lines,
        [
            "No Claude plan can answer.",
            "Anthropic refused the sign-in of Claude B at 01:31.",
            "Anthropic refused Claude A at 01:30: \u{201c}This organization has been \
             disabled.\u{201d}",
        ]
    );
}

#[test]
fn a_sign_in_that_ends_is_named_two_weeks_before() {
    let mut facts = facts();
    let seen = &mut facts.view.accounts[1];
    Arc::make_mut(&mut seen.account).sign_in.expires_at = Some(NOW + 14 * 24 * HOUR);
    assert_eq!(
        said(&headline(&facts)).0,
        "Everything is running. By 8 January: sign\u{a0}in to Claude B again."
    );
}

#[test]
fn a_vendor_that_refuses_all_plans_at_once_is_not_blamed_on_the_sign_ins() {
    let mut facts = facts();
    let words = "This client is no longer supported.";
    refuse(&mut facts, 1, NOW - 4 * MINUTE, words);
    refuse(&mut facts, 2, NOW - 3 * MINUTE, words);
    assert_says(
        &facts,
        "Running on ChatGPT.",
        &[
            "Anthropic refuses all your plans since 01:30. That is probably not your sign-ins: \
             this version of OpenGateway may be too old for Claude.",
            "If the update does not help, sign\u{a0}in to Claude A and Claude B again.",
        ],
    );
    assert_eq!(headline(&facts).action, Action::Update);
}

#[test]
fn the_version_is_not_blamed_for_sign_ins_and_closed_accounts() {
    let asks_to_sign_in = |facts: &Facts| matches!(headline(facts).action, Action::SignIn(..));
    let mut signed_out = facts();
    keep_out(&mut signed_out, 1, Why::SignIn, NOW - 4 * MINUTE, NOW);
    keep_out(&mut signed_out, 2, Why::SignIn, NOW - 3 * MINUTE, NOW);
    assert!(asks_to_sign_in(&signed_out));
    let refused_with = |a: &str, b: &str| {
        let mut facts = facts();
        refuse(&mut facts, 1, NOW - 4 * MINUTE, a);
        refuse(&mut facts, 2, NOW - 3 * MINUTE, b);
        facts
    };
    let closed = "This organization has been disabled.";
    assert!(asks_to_sign_in(&refused_with(closed, closed)));
    assert!(asks_to_sign_in(&refused_with("One reason.", "Another.")));
}

#[test]
fn agents_wait_for_the_first_account_back() {
    let mut facts = facts();
    for id in [1, 2, 3] {
        use_up(&mut facts, id, NOW + (i64::from(id == 2) + 1) * 2 * MINUTE);
    }
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts.view.working = vec![agent("Claude Code", 1, Doing::Waiting)];
    assert_says(
        &facts,
        "Your agents are waiting.",
        &["Claude A is back at 01:36. They go on by themselves."],
    );
}

#[test]
fn another_vendor_stands_in_and_is_named_once_it_has_answered() {
    let mut facts = facts();
    use_up(&mut facts, 1, NOW + 119 * MINUTE);
    use_up(&mut facts, 2, NOW + 3 * HOUR);
    assert_says(
        &facts,
        "Running on ChatGPT.",
        &["Claude is used up until 03:33."],
    );
    facts.recent.push(Answer {
        at: NOW,
        computer: "macbook".to_owned(),
        program: "Claude Code".to_owned(),
        conversation: None,
        asked: "claude-opus-5-6".to_owned(),
        answered: Some("gpt-6.1-sol".to_owned()),
        account: "ChatGPT C".to_owned(),
        ms: 1,
        left: None,
    });
    assert_eq!(
        said(&headline(&facts)).1,
        ["Claude is used up until 03:33. Claude Code gets gpt-6.1-sol until then."]
    );
}

#[test]
fn a_paid_key_is_said_to_be_paid() {
    let mut facts = facts();
    for id in [1, 2] {
        use_up(&mut facts, id, NOW + 119 * MINUTE);
    }
    use_up(&mut facts, 3, NOW + 5 * HOUR);
    assert_says(
        &facts,
        "Running on your paid Anthropic key P.",
        &["Every plan is used up. Claude A is back at 03:33."],
    );
}

fn all_out() -> Facts {
    let mut facts = facts();
    use_up(&mut facts, 1, NOW + 119 * MINUTE);
    use_up(&mut facts, 2, NOW + 209 * MINUTE);
    use_up(&mut facts, 3, NOW + 149 * MINUTE);
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts
}

#[test]
fn nothing_left() {
    let mut facts = all_out();
    facts.view.working = vec![
        agent("Claude Code", 1, Doing::Stopped),
        agent("Codex", 3, Doing::Stopped),
    ];
    assert_says(
        &facts,
        "Your agents have stopped.",
        &[
            "Claude Code can go on at 03:33 with Claude A, Codex at 04:03 with ChatGPT C.",
            "Sooner: add money to Anthropic key P.",
            "Then type \u{201c}continue\u{201d} in each agent.",
        ],
    );
    let accounts = accounts(&facts);
    assert_eq!(accounts.heading, Some("In the order they come back"));
    let order: Vec<&str> = accounts.plans.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(order, ["Claude A", "ChatGPT C", "Claude B"]);
    let event = |event| Happened {
        at: NOW - MINUTE,
        event,
        agents: Vec::new(),
        went_on_at: None,
    };
    let failure = Event::Failed(crate::book::Failure {
        computer: "macbook".to_owned(),
        program: "Codex".to_owned(),
        model: "gpt-6.1-sol".to_owned(),
        account: "ChatGPT C".to_owned(),
        status: 400,
        words: "no".to_owned(),
        conversation: None,
    });
    // The same failure asked again is one line in the history, and one failure everywhere.
    facts.happened = vec![
        event(Event::Stopped { until: None }),
        event(failure.clone()),
        event(failure),
    ];
    assert_eq!(
        today(&facts).unwrap(),
        "Today 312 requests were answered, 5 of them after a change of account. 1 failed. Agents \
         stopped once."
    );
    assert_eq!(
        crate::words::history::summary(&facts).unwrap(),
        "Today 312 requests answered, 5 of them after a change of account. 1 failed. Agents \
         stopped once."
    );
}

#[test]
fn a_sign_in_that_would_free_stopped_agents_is_offered() {
    let mut facts = all_out();
    facts.view.accounts[1].outs.clear();
    keep_out(&mut facts, 2, Why::SignIn, NOW - MINUTE, NOW);
    facts.view.working = vec![agent("Claude Code", 1, Doing::Stopped)];
    assert_says(
        &facts,
        "Your agents have stopped.",
        &[
            "Claude Code can go on at 03:33 with Claude A.",
            "Sooner: sign\u{a0}in to Claude B again.",
            "Then type \u{201c}continue\u{201d} in each agent.",
        ],
    );
    assert_eq!(
        headline(&facts).action,
        Action::SignIn(2, "Sign in to Claude B again".to_owned())
    );
    // A Claude plan would not help Codex.
    facts.view.working = vec![agent("Codex", 3, Doing::Stopped)];
    assert_eq!(headline(&facts).action, Action::Add);
}

#[test]
fn a_vendor_that_refuses_all_plans_is_named_when_agents_have_stopped_too() {
    let mut facts = facts();
    let words = "This client is no longer supported.";
    refuse(&mut facts, 1, NOW - 4 * MINUTE, words);
    refuse(&mut facts, 2, NOW - 3 * MINUTE, words);
    use_up(&mut facts, 3, NOW + 149 * MINUTE);
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts.view.working = vec![agent("Claude Code", 1, Doing::Stopped)];
    assert_says(
        &facts,
        "Your agents have stopped.",
        &[
            "Anthropic refuses all your plans since 01:30. That is probably not your sign-ins: \
             this version of OpenGateway may be too old for Claude.",
            "If the update does not help, sign\u{a0}in to Claude A and Claude B again.",
            "Claude Code can go on at 04:03 with ChatGPT C.",
            "Then type \u{201c}continue\u{201d} in each agent.",
        ],
    );
    assert_eq!(headline(&facts).action, Action::Update);
}

#[test]
fn a_stop_without_a_time_says_who_was_refused() {
    let mut facts = facts();
    facts.view.accounts.remove(1);
    keep_out(&mut facts, 1, Why::SignIn, NOW - MINUTE, NOW);
    keep_out(&mut facts, 3, Why::SignIn, NOW - MINUTE, NOW);
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts.view.working = vec![agent("Claude Code", 1, Doing::Stopped)];
    assert_says(
        &facts,
        "Your agents have stopped.",
        &[
            "Claude A and ChatGPT C were refused. Anthropic key P has no money left. Add money to \
             go on.",
        ],
    );
    assert_eq!(
        headline(&facts).action,
        Action::SignIn(1, "Sign in to Claude A again".to_owned())
    );
}

#[test]
fn a_sign_in_to_renew_does_not_hide_a_paid_key() {
    let mut facts = facts();
    keep_out(&mut facts, 1, Why::SignIn, NOW - 4 * MINUTE, NOW);
    moved(&mut facts, "Claude A", Why::SignIn, "Anthropic key P");
    use_up(&mut facts, 2, NOW + 209 * MINUTE);
    use_up(&mut facts, 3, NOW + 149 * MINUTE);
    assert_says(
        &facts,
        "Running on your paid Anthropic key P. One thing to do: sign\u{a0}in to Claude A again.",
        &[
            "No plan can answer. ChatGPT C is back at 04:03.",
            "Anthropic refused the sign-in of Claude A at 01:30. Its work went on with Anthropic key \
             P.",
        ],
    );
    let seen = &mut facts.view.accounts[0];
    seen.outs.clear();
    Arc::make_mut(&mut seen.account).sign_in.expires_at = Some(NOW + 24 * HOUR);
    use_up(&mut facts, 1, NOW + 119 * MINUTE);
    assert_eq!(
        said(&headline(&facts)).0,
        "Running on your paid Anthropic key P. By 26 December: sign\u{a0}in to Claude A again."
    );
}

#[test]
fn nothing_is_said_to_run_while_nobody_works() {
    let mut facts = facts();
    facts.view.working.clear();
    let seen = &mut facts.view.accounts[1];
    Arc::make_mut(&mut seen.account).sign_in.expires_at = Some(NOW + 24 * HOUR);
    assert_says(
        &facts,
        "Ready. By 26 December: sign\u{a0}in to Claude B again.",
        &["No agent is working."],
    );
}

#[test]
fn an_outage_promises_no_time() {
    let mut facts = facts();
    for id in 1..=4 {
        keep_out(
            &mut facts,
            id,
            Why::Outage,
            NOW - id * MINUTE,
            NOW + id * 1_000,
        );
    }
    facts.view.working = vec![agent("Claude Code", 1, Doing::Waiting)];
    assert_says(
        &facts,
        "Your agents are waiting.",
        &["No account has answered since 01:33. They go on by themselves as soon as one does."],
    );
    let accounts = accounts(&facts);
    assert_eq!(accounts.heading, None);
    let order: Vec<&str> = accounts.plans.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(order, ["Claude A", "Claude B", "ChatGPT C"]);
}

#[test]
fn an_outage_keeps_the_time_it_began() {
    let mut facts = facts();
    moved(&mut facts, "Claude A", Why::Outage, "Claude B");
    keep_out(&mut facts, 1, Why::Outage, NOW - MINUTE, NOW + MINUTE);
    facts.view.accounts[0].outs[0].times = 3;
    assert_eq!(accounts(&facts).plans[0].status, "No answer since 01:30");
}

#[test]
fn paused_accounts_need_no_other_account() {
    let mut facts = facts();
    for seen in &mut facts.view.accounts {
        Arc::make_mut(&mut seen.account).paused = true;
    }
    assert_says(&facts, "Nothing can answer.", &["Every account is paused."]);
    assert_eq!(headline(&facts).action, Action::None);
}

#[test]
fn nobody_is_said_to_have_stopped_who_was_never_refused() {
    let mut facts = all_out();
    facts.view.working.clear();
    assert_eq!(said(&headline(&facts)).0, "Nothing can answer until 03:33.");
}

#[test]
fn free_again_after_a_stop_until_they_ask() {
    let mut facts = facts();
    facts.view.working = vec![
        agent("Claude Code", 1, Doing::Stopped),
        agent("Claude Code", 1, Doing::Stopped),
    ];
    assert_says(
        &facts,
        "Claude A can answer.",
        &[
            "2 Claude Code agents stopped at 01:33 and wait for you. Type \u{201c}continue\u{201d} in each.",
        ],
    );
}

#[test]
fn a_plan_added_after_a_stop_frees_some_and_the_others_are_told_when() {
    let mut facts = all_out();
    facts.view.accounts.push(account(5, "E", Kind::ClaudePlan));
    facts.view.working = vec![
        agent("Codex", 3, Doing::Stopped),
        agent("Claude Code", 1, Doing::Stopped),
    ];
    assert_says(
        &facts,
        "Claude E can answer.",
        &[
            "1 Claude Code agent stopped at 01:33 and waits for you. Type \u{201c}continue\u{201d} in it.",
            "Codex can go on at 04:03 with ChatGPT C.",
        ],
    );
}

#[test]
fn a_new_start() {
    let mut facts = facts();
    facts.view.accounts.clear();
    assert_says(&facts, "Nothing can answer yet.", &["Add your first plan."]);
    assert_eq!(headline(&facts).action, Action::Choices);
}

#[test]
fn accounts_without_a_computer() {
    let mut facts = facts();
    facts.view.computers.clear();
    facts.view.accounts.truncate(1);
    facts.view.working.clear();
    assert_says(
        &facts,
        "Claude A can answer. No computer uses it yet.",
        &["On a computer with Claude Code or Codex, paste:"],
    );
    assert_eq!(headline(&facts).action, Action::Line);
}

#[test]
fn a_share_says_how_old_it_is_and_ends_with_its_window() {
    let mut facts = facts();
    facts.view.accounts[0].shares = Some(Shares {
        windows: vec![
            Share {
                window_minutes: 300,
                left: 88,
                ends_at: Some(NOW - MINUTE),
            },
            Share {
                window_minutes: 10_080,
                left: 64,
                ends_at: Some(NOW + 100 * HOUR),
            },
        ],
        extra_until: None,
        seen_at: NOW - 204 * MINUTE,
    });
    let meters = &accounts(&facts).plans[0].meters;
    assert_eq!(meters.len(), 1);
    assert_eq!(
        (meters[0].name.as_str(), meters[0].note.as_str()),
        ("week", "as of Thu")
    );
}

#[test]
fn a_used_up_account_says_why_until_when_and_what_is_left() {
    let mut facts = facts();
    use_up(&mut facts, 1, NOW + 72 * HOUR);
    facts.view.accounts[0].shares = Some(Shares {
        windows: vec![Share {
            window_minutes: 10_080,
            left: 59,
            ends_at: Some(NOW + 100 * HOUR),
        }],
        extra_until: None,
        seen_at: NOW,
    });
    let row = &accounts(&facts).plans[0];
    assert_eq!(row.status, "Used up until Monday 01:34 (in 3 days)");
    assert_eq!(
        row.short.as_deref(),
        Some("Used up until Mon 01:34 (3 days)")
    );
    assert_eq!(row.note, "5-hour limit");
    let week = row.meters.first().unwrap();
    assert_eq!((week.name.as_str(), week.left), ("week", 59));
}

#[test]
fn a_paid_key_says_for_whom_it_was_used_today() {
    let mut facts = facts();
    facts.paid.push(PaidUse {
        account: "Anthropic key P".to_owned(),
        questions: 12,
        last_at: NOW - 53 * MINUTE,
        asked_by: vec![("opencode".to_owned(), "claude-opus-5-6".to_owned())],
    });
    let row = &accounts(&facts).paid[0];
    assert_eq!(
        row.note,
        "12 requests today, for opencode asking for Claude"
    );
    assert_eq!(row.about[0], "Last used today at 00:41.");
    let mut asked_by = |asked: &[(&str, &str)]| {
        let owned = |(program, model): &(&str, &str)| ((*program).to_owned(), (*model).to_owned());
        facts.paid[0].asked_by = asked.iter().map(owned).collect();
        accounts(&facts).paid[0].note.clone()
    };
    let agent = ("Claude Code", "claude-opus-5-6");
    let small = ("Claude Code", "claude-haiku-5");
    let script = ("script", "claude-opus-5-6");
    let codex = ("Codex", "gpt-6.1-sol");
    assert_eq!(
        asked_by(&[agent, small]),
        "12 requests today, for Claude Code"
    );
    assert_eq!(
        asked_by(&[agent, script, small]),
        "12 requests today, for Claude Code and script asking for Claude"
    );
    assert_eq!(
        asked_by(&[agent, script, codex]),
        "12 requests today, for Claude Code and 2 others"
    );
}

#[test]
fn another_vendors_plan_has_a_key_and_says_once_with_what_it_steps_in() {
    let mut facts = facts();
    let mut other = account(5, "E", Kind::OtherPlan);
    Arc::make_mut(&mut other.account).other = Some(crate::book::Other {
        vendor: "MiniMax".to_owned(),
        address: "https://minimax.example".to_owned(),
        models: vec!["MiniMax-M4".to_owned()],
        steps_in_with: "MiniMax-M4".to_owned(),
        reads: 200_000,
    });
    facts.view.accounts.push(other);
    let row = accounts(&facts).plans.pop().unwrap();
    assert_eq!(row.note, "steps in with MiniMax-M4");
    assert_eq!(row.about, Vec::<String>::new());
    keep_out(&mut facts, 5, Why::SignIn, NOW - MINUTE, NOW);
    let row = accounts(&facts).plans.pop().unwrap();
    assert_eq!(row.status, "Key refused");
    assert_eq!(row.about, ["Steps in with MiniMax-M4."]);
    assert_eq!(
        headline(&facts).action,
        Action::SignIn(5, "Paste a new key for MiniMax E".to_owned())
    );
}

#[test]
fn accounts_added_in_a_row_are_one_line() {
    let added = |account: &str| Happened {
        at: NOW,
        event: Event::AccountAdded {
            account: account.to_owned(),
        },
        agents: Vec::new(),
        went_on_at: None,
    };
    let mut facts = facts();
    facts.happened = vec![added("Claude B"), added("Claude A")];
    let told: Vec<String> = entries(&facts).map(|e| e.text.to_string()).collect();
    assert_eq!(told, ["Claude A and Claude B were added."]);
    facts.happened[0].event = Event::MayLook {
        computer: "Safari on iPhone".to_owned(),
    };
    let told: Vec<String> = entries(&facts).map(|e| e.text.to_string()).collect();
    assert_eq!(
        told,
        [
            "Safari on iPhone signed in to this page.",
            "Claude A was added."
        ]
    );
}

#[test]
fn a_browser_says_what_it_may_do_and_since_when() {
    let browser = |id| Computer {
        id,
        name: format!("Safari {id}"),
        role: Role::Page,
        key_hash: [0; 32],
        zone: None,
    };
    let mut facts = facts();
    facts.happened.push(Happened {
        at: NOW - 48 * HOUR,
        event: Event::MayLook {
            computer: "Safari 2".to_owned(),
        },
        agents: Vec::new(),
        went_on_at: None,
    });
    assert_eq!(
        doing(&facts, &browser(2), 7),
        "May change everything here, signed in Wednesday 01:34"
    );
    assert_eq!(
        doing(&facts, &browser(2), 2),
        "This browser, signed in Wednesday 01:34"
    );
    assert_eq!(doing(&facts, &browser(3), 2), "May change everything here");
}

#[test]
fn nobody_has_answered_since_the_last_answer_at_the_earliest() {
    let mut facts = facts();
    for id in 1..=4 {
        keep_out(&mut facts, id, Why::Outage, NOW - 90 * MINUTE, NOW + MINUTE);
    }
    facts.view.working = vec![agent("Claude Code", 1, Doing::Waiting)];
    facts.recent.push(answered(NOW - 4 * MINUTE, "ChatGPT C"));
    assert_eq!(
        said(&headline(&facts)).1,
        ["No account has answered since 01:30. They go on by themselves as soon as one does."]
    );
}

#[test]
fn a_silence_is_seen_although_it_is_recorded_for_one_model() {
    let mut facts = facts();
    keep_out(&mut facts, 1, Why::Silent, NOW - MINUTE, NOW + MINUTE);
    facts.view.accounts[0].outs[0].model = Some("claude-opus-5-6".to_owned());
    assert_eq!(accounts(&facts).plans[0].status, "No answer since 01:33");
}

#[test]
fn a_paid_key_that_agents_have_gone_to_is_named_during_a_hiccup() {
    let mut facts = facts();
    for id in [1, 2] {
        keep_out(&mut facts, id, Why::Outage, NOW - MINUTE, NOW + MINUTE);
    }
    use_up(&mut facts, 3, NOW + 149 * MINUTE);
    facts.view.working.clear();
    assert_eq!(said(&headline(&facts)).0, "Ready.");
    facts.view.working = vec![agent("Claude Code", 4, Doing::Asking)];
    assert_says(
        &facts,
        "Running on your paid Anthropic key P.",
        &["No plan can answer. ChatGPT C is back at 04:03."],
    );
}

#[test]
fn a_sign_in_that_has_ended_has_no_date_to_come() {
    let mut facts = facts();
    let seen = &mut facts.view.accounts[1];
    Arc::make_mut(&mut seen.account).sign_in.expires_at = Some(NOW - 24 * HOUR);
    assert_eq!(
        said(&headline(&facts)).0,
        "Everything is running. One thing to do: sign\u{a0}in to Claude B again."
    );
}

#[test]
fn the_plan_that_stands_in_for_a_vendor_is_the_one_that_is_open() {
    let mut facts = facts();
    let words = "This client is no longer supported.";
    refuse(&mut facts, 1, NOW - 4 * MINUTE, words);
    refuse(&mut facts, 2, NOW - 3 * MINUTE, words);
    use_up(&mut facts, 3, NOW + 149 * MINUTE);
    facts.view.accounts.push(account(5, "K", Kind::OtherPlan));
    assert_eq!(said(&headline(&facts)).0, "Running on another plan.");
}

#[test]
fn each_program_waits_for_an_account_that_may_serve_it() {
    let mut facts = facts();
    use_up(&mut facts, 1, NOW + 2 * MINUTE);
    use_up(&mut facts, 2, NOW + 2 * MINUTE);
    use_up(&mut facts, 3, NOW + 4 * MINUTE);
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts.view.working = vec![agent("Codex", 3, Doing::Waiting)];
    assert_eq!(
        said(&headline(&facts)).1,
        ["ChatGPT C is back at 01:38. They go on by themselves."]
    );
    facts
        .view
        .working
        .push(agent("Claude Code", 1, Doing::Waiting));
    assert_eq!(
        said(&headline(&facts)).1,
        [
            "Claude Code can go on at 01:36 with Claude A, Codex at 01:38 with ChatGPT C. They go \
             on by themselves."
        ]
    );
}

#[test]
fn programs_that_stopped_are_named_while_another_works() {
    let mut facts = facts();
    keep_out(&mut facts, 3, Why::SignIn, NOW - MINUTE, NOW);
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts.view.working = vec![
        agent("Claude Code", 2, Doing::Thinking),
        agent("Codex", 3, Doing::Stopped),
        agent("opencode", 3, Doing::Stopped),
    ];
    assert_says(
        &facts,
        "Codex and opencode have stopped.",
        &["ChatGPT C was refused. Anthropic key P has no money left. Add money to go on."],
    );
}

#[test]
fn an_empty_key_is_named_when_there_is_nothing_else() {
    let mut facts = facts();
    facts.view.accounts.drain(..3);
    keep_out(&mut facts, 4, Why::NoMoney, NOW, NOW + HOUR);
    facts.view.working = vec![agent("Claude Code", 4, Doing::Stopped)];
    assert_says(
        &facts,
        "Your agents have stopped.",
        &["Anthropic key P has no money left. Add money to go on."],
    );
}
