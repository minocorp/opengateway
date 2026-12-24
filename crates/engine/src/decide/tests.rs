use super::*;

mod week;

fn account(name: &str, vendor: Vendor, billing: Billing) -> Account {
    Account {
        name: name.to_owned(),
        vendor,
        billing,
        week_ends: None,
        extra_until: None,
    }
}

fn accounts() -> Vec<Account> {
    vec![
        account("A", Vendor::Anthropic, Billing::Plan),
        account("B", Vendor::Anthropic, Billing::Plan),
        account("C", Vendor::OpenAi, Billing::Plan),
        account("P", Vendor::Anthropic, Billing::Key),
    ]
}

fn question(model: &str, claude_code: bool) -> Question<'_> {
    Question {
        model,
        claude_code,
        tokens: 100,
        asked_at: 0,
        patience_until: 240_000,
        excluded: &[],
        last: None,
        refused: None,
    }
}

fn send(account: usize) -> Choice {
    Choice::Send {
        account,
        probe: false,
    }
}

fn pick(question: &Question<'_>, accounts: &[Account], outs: &[Out], now: i64) -> Choice {
    decide(question, accounts, outs, &Rules::default(), now)
}

fn fail(outs: &mut Vec<Out>, account: usize, trouble: Trouble, sent_at: i64, now: i64) {
    let call = Failed {
        account,
        model: "claude-x",
        sent_at,
    };
    record(outs, &call, trouble, &Rules::default(), now);
}

fn out(outs: &mut Vec<Out>, account: usize, trouble: Trouble) {
    fail(outs, account, trouble, 0, 0);
}

fn limit(until: i64) -> Trouble {
    Trouble::Limit {
        until: Some(until),
        model_only: false,
    }
}

#[test]
fn claude_plans_serve_only_claude_code() {
    let accounts = accounts();
    assert_eq!(
        pick(&question("claude-x", true), &accounts, &[], 0),
        send(0)
    );
    assert_eq!(
        pick(&question("claude-x", false), &accounts, &[], 0),
        send(3)
    );
    assert_eq!(pick(&question("gpt-x", true), &accounts, &[], 0), send(2));
}

#[test]
fn other_vendor_plan_comes_before_the_paid_key() {
    let mut outs = Vec::new();
    out(&mut outs, 0, limit(1_000_000));
    out(&mut outs, 1, limit(1_000_000));
    let accounts = accounts();
    assert_eq!(
        pick(&question("claude-x", true), &accounts, &outs, 1),
        send(2)
    );
}

#[test]
fn a_paid_key_waits_for_a_probe_after_45_seconds() {
    let mut outs = Vec::new();
    out(&mut outs, 0, limit(1_000_000));
    out(&mut outs, 1, limit(1_000_000));
    out(&mut outs, 2, limit(1_000_000));
    let accounts = accounts();
    let asked = question("claude-x", true);
    assert_eq!(
        pick(&asked, &accounts, &outs, 45_000),
        Choice::Send {
            account: 0,
            probe: true
        }
    );
}

#[test]
fn waits_for_a_return_within_the_limit_and_refuses_otherwise() {
    let accounts = vec![account("A", Vendor::Anthropic, Billing::Plan)];
    let asked = question("claude-x", true);
    let mut outs = Vec::new();
    out(&mut outs, 0, limit(60_000));
    assert_eq!(pick(&asked, &accounts, &outs, 1), Choice::Wait(60_000));
    out(&mut outs, 0, limit(1_800_000));
    assert_eq!(
        pick(&asked, &accounts, &outs, 1),
        Choice::Refuse(Some((1_800_000, 0)))
    );
}

#[test]
fn failures_of_calls_sent_before_the_record_change_nothing() {
    let mut outs = Vec::new();
    for now in [10, 11, 12] {
        fail(&mut outs, 0, Trouble::Outage, 0, now);
    }
    assert_eq!(outs.first().map(|o| o.until), Some(5_010));
    fail(&mut outs, 0, Trouble::Outage, 6_000, 6_000);
    assert_eq!(outs.first().map(|o| o.until), Some(16_000));
}

#[test]
fn everything_that_is_out_has_an_end() {
    for trouble in [
        Trouble::NoMoney,
        Trouble::Banned,
        Trouble::SignIn,
        Trouble::Limit {
            until: None,
            model_only: false,
        },
    ] {
        let mut outs = Vec::new();
        out(&mut outs, 0, trouble);
        assert!(outs.iter().all(|o| o.until <= 900_000), "{trouble:?}");
    }
}

#[test]
fn another_vendors_plan_is_tried_after_ten_minutes_not_before() {
    let mut outs = Vec::new();
    out(&mut outs, 0, limit(10_000_000));
    out(&mut outs, 1, limit(10_000_000));
    let accounts = accounts();
    let asked = question("claude-x", true);
    assert_eq!(pick(&asked, &accounts, &outs, 599_999), send(2));
    assert_eq!(
        pick(&asked, &accounts, &outs, 600_000),
        Choice::Send {
            account: 0,
            probe: true
        }
    );
}

#[test]
fn a_model_limit_leaves_the_other_models() {
    let mut outs = Vec::new();
    out(
        &mut outs,
        0,
        Trouble::Limit {
            until: Some(1_000_000),
            model_only: true,
        },
    );
    let accounts = accounts();
    assert_eq!(
        pick(&question("claude-x", true), &accounts, &outs, 1),
        send(1)
    );
    assert_eq!(
        pick(&question("claude-y", true), &accounts, &outs, 1),
        send(0)
    );
}

#[test]
fn the_week_that_ends_soonest_goes_first_and_an_ended_one_counts_as_first() {
    let mut accounts = accounts();
    let asked = question("claude-x", true);
    for (index, end) in [(0, 500), (1, 100)] {
        if let Some(a) = accounts.get_mut(index) {
            a.week_ends = Some(end);
        }
    }
    assert_eq!(pick(&asked, &accounts, &[], 0), send(1));
    assert_eq!(pick(&asked, &accounts, &[], 100), send(1));
    assert_eq!(pick(&asked, &accounts, &[], 500), send(0));
}

#[test]
fn probes_of_one_out_grow_apart() {
    let mut outs = Vec::new();
    for index in 0..3 {
        out(&mut outs, index, limit(10_000_000));
    }
    let accounts = accounts();
    let asked = question("claude-x", true);
    for index in 0..3 {
        probed(&mut outs, index, 45_000);
    }
    assert_eq!(pick(&asked, &accounts, &outs, 134_999), send(3));
    assert!(matches!(
        pick(&asked, &accounts, &outs, 135_000),
        Choice::Send { probe: true, .. }
    ));
}

#[test]
fn a_blip_of_a_whole_vendor_is_waited_out() {
    let mut outs = Vec::new();
    out(&mut outs, 0, Trouble::Outage);
    out(&mut outs, 1, Trouble::Outage);
    let accounts = accounts();
    let asked = question("claude-x", true);
    assert_eq!(pick(&asked, &accounts, &outs, 1), Choice::Wait(5_000));
    assert_eq!(pick(&asked, &accounts, &outs, 15_000), send(0));
}

#[test]
fn a_refused_conversation_goes_elsewhere_once() {
    let accounts = accounts();
    let asked = Question {
        refused: Some("A"),
        last: Some("A"),
        ..question("claude-x", true)
    };
    assert_eq!(pick(&asked, &accounts, &[], 0), send(1));
}
