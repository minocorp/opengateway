use super::*;

mod week;

const A: AccountId = 1;
const B: AccountId = 2;
const C: AccountId = 3;
const P: AccountId = 5;

fn account(id: AccountId, kind: Kind) -> Account {
    Account {
        id,
        kind,
        models: Vec::new(),
        reads: 400_000,
        ends_at: None,
        extra_until: None,
        paused: false,
    }
}

fn accounts() -> Vec<Account> {
    vec![
        account(A, Kind::ClaudePlan),
        account(B, Kind::ClaudePlan),
        account(C, Kind::ChatGptPlan),
        account(P, Kind::AnthropicKey),
    ]
}

fn question(model: &str, claude_code: bool) -> Question<'_> {
    Question {
        model,
        claude_code,
        tokens: 100,
        patience_until: 240_000,
        cannot_read: &[],
        last: None,
        called_invalid_by: None,
    }
}

fn claude() -> Question<'static> {
    question("claude-x", true)
}

fn send(account: AccountId) -> Choice {
    Choice::Send {
        account,
        knock: false,
    }
}

fn knock(account: AccountId) -> Choice {
    Choice::Send {
        account,
        knock: true,
    }
}

fn fail(outs: &mut Vec<Out>, account: AccountId, trouble: Trouble, sent_at: i64, now: i64) {
    let call = Call {
        account,
        model: "claude-x",
        sent_at,
    };
    record(outs, &call, trouble, now);
}

fn outs(troubles: &[(AccountId, Trouble)]) -> Vec<Out> {
    let mut outs = Vec::new();
    for (account, trouble) in troubles {
        fail(&mut outs, *account, *trouble, 0, 0);
    }
    outs
}

fn limit(until: i64) -> Trouble {
    Trouble::Limit {
        until: Some(until),
        window_minutes: Some(300),
        this_model: false,
    }
}

#[test]
fn claude_plans_serve_only_claude_code() {
    let accounts = accounts();
    assert_eq!(decide(&claude(), &accounts, &[], 0), send(A));
    assert_eq!(
        decide(&question("claude-x", false), &accounts, &[], 0),
        send(P)
    );
    assert_eq!(decide(&question("gpt-x", true), &accounts, &[], 0), send(C));
}

#[test]
fn a_model_nobody_knows_yet_goes_to_its_vendor() {
    let mut accounts = accounts();
    let mut other = account(4, Kind::OtherPlan);
    other.models = vec!["glm-5".to_owned(), "claude-small".to_owned()];
    accounts.push(other);
    let choose = |model| decide(&question(model, false), &accounts, &[], 0);
    assert_eq!(choose("gpt-99"), send(C));
    assert_eq!(choose("o9-preview"), send(C));
    assert_eq!(choose("glm-5"), send(4));
    assert_eq!(choose("claude-small"), send(4));
}

#[test]
fn a_plan_of_another_vendor_comes_before_the_paid_key() {
    let outs = outs(&[(A, limit(1_000_000)), (B, limit(1_000_000))]);
    assert_eq!(decide(&claude(), &accounts(), &outs, 1), send(C));
}

#[test]
fn a_plan_that_bills_extra_waits_behind_every_other_plan() {
    let mut accounts = accounts();
    accounts[0].extra_until = Some(100);
    accounts[1].extra_until = Some(100);
    assert_eq!(decide(&claude(), &accounts, &[], 0), send(C));
    assert_eq!(decide(&claude(), &accounts, &[], 100), send(A));
}

#[test]
fn the_question_knocks_before_a_worse_rank_answers() {
    let used_up = outs(&[(A, limit(1_000_000)), (B, limit(1_000_000))]);
    assert_eq!(decide(&claude(), &accounts(), &used_up, 44_999), send(C));
    assert_eq!(decide(&claude(), &accounts(), &used_up, 45_000), knock(A));
}

#[test]
fn knocks_grow_apart_up_to_five_minutes() {
    let mut used_up = outs(&[(A, limit(100_000_000)), (B, limit(100_000_000))]);
    let mut now = 0;
    for distance in [45_000, 90_000, 180_000, 300_000, 300_000] {
        assert_eq!(
            decide(&claude(), &accounts(), &used_up, now + distance - 1),
            send(C)
        );
        now += distance;
        assert_eq!(decide(&claude(), &accounts(), &used_up, now), knock(A));
        knocked(&mut used_up, A, now);
        knocked(&mut used_up, B, now);
    }
}

#[test]
fn nobody_knocks_where_the_rank_would_not_change() {
    let used_up = outs(&[(A, limit(1_000_000))]);
    assert_eq!(decide(&claude(), &accounts(), &used_up, 900_000), send(B));
}

#[test]
fn waits_for_a_return_within_its_patience_and_refuses_otherwise() {
    let accounts = [account(A, Kind::ClaudePlan)];
    let soon = outs(&[(A, limit(60_000))]);
    assert_eq!(decide(&claude(), &accounts, &soon, 1), Choice::Wait(60_000));
    let late = outs(&[(A, limit(1_800_000))]);
    assert_eq!(
        decide(&claude(), &accounts, &late, 1),
        Choice::Refuse(Some((1_800_000, A)))
    );
}

#[test]
fn nobody_waits_for_an_owner() {
    let accounts = [account(A, Kind::ClaudePlan), account(B, Kind::ClaudePlan)];
    for trouble in [Trouble::SignIn, Trouble::Refused, Trouble::NoMoney] {
        let outs = outs(&[(A, trouble), (B, limit(1_800_000))]);
        assert_eq!(
            decide(&claude(), &accounts, &outs, 1),
            Choice::Refuse(Some((1_800_000, B))),
            "{trouble:?}"
        );
    }
}

#[test]
fn a_refusal_names_no_time_that_no_vendor_named() {
    let unnamed = Trouble::Limit {
        until: None,
        window_minutes: None,
        this_model: false,
    };
    let outs = outs(&[(A, unnamed)]);
    let accounts = [account(A, Kind::ClaudePlan)];
    assert_eq!(decide(&claude(), &accounts, &outs, 1), Choice::Refuse(None));
}

#[test]
fn failures_of_calls_sent_before_the_record_change_nothing() {
    let mut outs = Vec::new();
    for now in [10, 11, 12] {
        fail(&mut outs, A, Trouble::Outage, 0, now);
    }
    assert_eq!(outs[0].until, 5_010);
    fail(&mut outs, A, Trouble::Outage, 6_000, 6_000);
    assert_eq!(outs[0].until, 16_000);
}

#[test]
fn an_outage_while_knocking_does_not_lift_the_limit() {
    let mut outs = outs(&[(A, limit(1_000_000))]);
    fail(&mut outs, A, Trouble::Outage, 50_000, 50_000);
    assert_eq!(outs.len(), 1);
    assert_eq!(outs[0].until, 1_000_000);
}

#[test]
fn no_trouble_shuts_an_account_out_for_ever() {
    for trouble in [
        Trouble::NoMoney,
        Trouble::Refused,
        Trouble::SignIn,
        Trouble::Outage,
        Trouble::Silent,
    ] {
        let mut outs = Vec::new();
        let mut now = 0;
        for _ in 0..30 {
            fail(&mut outs, A, trouble, now, now);
            assert!(outs[0].until - now <= HOUR, "{trouble:?}");
            now = outs[0].until;
        }
    }
}

#[test]
fn a_limit_of_one_model_and_a_silence_leave_the_other_models() {
    let of_one_model = Trouble::Limit {
        until: Some(1_000_000),
        window_minutes: Some(10_080),
        this_model: true,
    };
    for trouble in [of_one_model, Trouble::Silent] {
        let outs = outs(&[(A, trouble)]);
        assert_eq!(decide(&claude(), &accounts(), &outs, 1), send(B));
        assert_eq!(
            decide(&question("claude-y", true), &accounts(), &outs, 1),
            send(A)
        );
    }
}

#[test]
fn a_whole_answer_clears_the_account() {
    let mut outs = outs(&[(A, limit(1_000_000)), (B, limit(1_000_000))]);
    let call = |sent_at| Call {
        account: A,
        model: "claude-x",
        sent_at,
    };
    assert_eq!(answered(&mut outs, &call(-1)).len(), 0);
    assert_eq!(answered(&mut outs, &call(1)).len(), 1);
    assert_eq!(outs.len(), 1);
}

#[test]
fn the_longest_window_that_ends_first_goes_first() {
    let mut accounts = accounts();
    accounts[0].ends_at = Some(500);
    accounts[1].ends_at = Some(100);
    assert_eq!(decide(&claude(), &accounts, &[], 0), send(B));
    accounts[0].ends_at = None;
    assert_eq!(decide(&claude(), &accounts, &[], 0), send(A));
    accounts[0].ends_at = Some(50);
    assert_eq!(decide(&claude(), &accounts, &[], 60), send(A));
}

#[test]
fn a_conversation_stays_and_moves_on_when_called_invalid() {
    let stays = Question {
        last: Some(B),
        ..claude()
    };
    assert_eq!(decide(&stays, &accounts(), &[], 0), send(B));
    let moves = Question {
        called_invalid_by: Some(B),
        ..stays
    };
    assert_eq!(decide(&moves, &accounts(), &[], 0), send(A));
}

#[test]
fn a_question_called_invalid_does_not_move_to_a_paid_key() {
    let accounts = [account(A, Kind::ClaudePlan), account(P, Kind::AnthropicKey)];
    let asked = Question {
        last: Some(A),
        called_invalid_by: Some(A),
        ..claude()
    };
    assert_eq!(decide(&asked, &accounts, &[], 0), send(A));
}

#[test]
fn a_question_too_long_for_whoever_is_free_can_be_shortened() {
    let accounts = [account(A, Kind::ClaudePlan), account(C, Kind::ChatGptPlan)];
    let used_up = outs(&[(A, limit(10_000_000))]);
    let long = Question {
        tokens: 600_000,
        ..claude()
    };
    assert_eq!(
        decide(&long, &accounts, &used_up, 1),
        Choice::TooLong(400_000)
    );
}

#[test]
fn a_clock_that_is_set_back_ends_what_was_out() {
    let mut outs = Vec::new();
    fail(&mut outs, A, Trouble::Outage, HOUR, HOUR);
    assert_eq!(decide(&claude(), &accounts(), &outs, HOUR), send(B));
    assert_eq!(decide(&claude(), &accounts(), &outs, 0), send(A));
    fail(&mut outs, A, Trouble::Outage, 1, 2);
    assert_eq!(decide(&claude(), &accounts(), &outs, 2), send(B));
}

#[test]
fn an_account_that_cannot_read_or_is_paused_is_left_out() {
    let mut accounts = accounts();
    accounts[0].paused = true;
    let long = Question {
        tokens: 600_000,
        cannot_read: &[B],
        ..claude()
    };
    assert_eq!(decide(&long, &accounts, &[], 0), send(P));
}

#[test]
fn a_silence_noticed_after_the_last_bench_counts() {
    let mut outs = Vec::new();
    fail(&mut outs, A, Trouble::Silent, 0, 90 * SECOND);
    let over = 150 * SECOND;
    assert_ne!(decide(&claude(), &accounts(), &outs, over - 1), send(A));
    fail(
        &mut outs,
        A,
        Trouble::Silent,
        65 * SECOND,
        over + 5 * SECOND,
    );
    let last = Question {
        last: Some(A),
        ..claude()
    };
    assert_eq!(
        decide(&last, &accounts(), &outs, over + 5 * SECOND),
        send(B)
    );
}

#[test]
fn the_first_words_of_an_answer_end_a_limit_but_no_outage() {
    let limit = Trouble::Limit {
        until: Some(HOUR),
        window_minutes: Some(300),
        this_model: false,
    };
    let call = Call {
        account: A,
        model: "claude-x",
        sent_at: 1,
    };
    assert!(is_back(&mut outs(&[(A, limit)]), &call));
    assert!(!is_back(&mut outs(&[(A, Trouble::Outage)]), &call));
}

#[test]
fn an_empty_key_is_tried_again_where_it_would_be_asked() {
    let mut all = vec![account(A, Kind::ClaudePlan), account(P, Kind::AnthropicKey)];
    let limit = Trouble::Limit {
        until: Some(HOUR),
        window_minutes: Some(300),
        this_model: false,
    };
    let mut known = outs(&[(A, limit), (P, Trouble::NoMoney)]);
    knocked(&mut known, A, 40 * SECOND);
    let back = Choice::Refuse(Some((HOUR, A)));
    assert_eq!(decide(&claude(), &all, &known, 44 * SECOND), back);
    assert_eq!(decide(&claude(), &all, &known, 45 * SECOND), knock(P));
    fail(&mut known, P, Trouble::Outage, 45 * SECOND, 46 * SECOND);
    assert!(known.iter().any(|out| out.why == Why::NoMoney));
    assert_eq!(decide(&claude(), &all, &known, 90 * SECOND), back);
    assert_eq!(decide(&claude(), &all, &known, 91 * SECOND), knock(P));
    all.push(account(C, Kind::ChatGptPlan));
    assert_eq!(decide(&claude(), &all, &known, 80 * SECOND), send(C));
}

#[test]
fn a_paid_key_with_a_limit_is_left_alone_until_its_time() {
    let limit = Trouble::Limit {
        until: Some(HOUR),
        window_minutes: None,
        this_model: false,
    };
    let known = outs(&[(P, limit)]);
    let all = [account(P, Kind::AnthropicKey)];
    assert_eq!(
        decide(&claude(), &all, &known, 10 * MINUTE),
        Choice::Refuse(Some((HOUR, P)))
    );
}

#[test]
fn every_trouble_lasts_as_long_as_its_kind_does() {
    let unnamed = Trouble::Limit {
        until: None,
        window_minutes: None,
        this_model: false,
    };
    for (trouble, expected) in [
        (unnamed, [15 * MINUTE; 4]),
        (Trouble::NoMoney, [15 * MINUTE; 4]),
        (Trouble::Silent, [MINUTE; 4]),
        (Trouble::Outage, [5_000, 10_000, 20_000, 40_000]),
        (
            Trouble::SignIn,
            [MINUTE, 2 * MINUTE, 4 * MINUTE, 8 * MINUTE],
        ),
        (
            Trouble::Refused,
            [MINUTE, 2 * MINUTE, 4 * MINUTE, 8 * MINUTE],
        ),
    ] {
        let mut outs = Vec::new();
        let mut now = 0;
        let lasted = expected.map(|_| {
            fail(&mut outs, A, trouble, now, now);
            let began = now;
            now = outs[0].until;
            now - began
        });
        assert_eq!(lasted, expected, "{trouble:?}");
    }
}

#[test]
fn a_knock_reaches_only_the_account_it_was_meant_for() {
    let mut used_up = outs(&[(A, limit(1_000_000)), (B, limit(1_000_000))]);
    knocked(&mut used_up, A, 45_000);
    assert_eq!(decide(&claude(), &accounts(), &used_up, 45_000), knock(B));
}

#[test]
fn nobody_knocks_at_an_account_whose_sign_in_is_refused_too() {
    let plans = [account(A, Kind::ClaudePlan), account(C, Kind::ChatGptPlan)];
    let of_one_model = Trouble::Limit {
        until: Some(1_000_000),
        window_minutes: None,
        this_model: true,
    };
    let mut out = outs(&[(A, of_one_model)]);
    assert_eq!(decide(&claude(), &plans, &out, 50_000), knock(A));
    fail(&mut out, A, Trouble::SignIn, 1, 1);
    assert_eq!(decide(&claude(), &plans, &out, 50_000), send(C));
}

#[test]
fn a_paid_key_is_not_knocked_at() {
    let accounts = [account(P, Kind::AnthropicKey), account(6, Kind::OpenAiKey)];
    let used_up = outs(&[(P, limit(1_000_000))]);
    assert_eq!(decide(&claude(), &accounts, &used_up, 900_000), send(6));
}

#[test]
fn a_plan_has_what_its_vendor_makes_and_another_plan_what_it_lists() {
    let mut other = account(4, Kind::OtherPlan);
    other.models = vec!["glm-5".to_owned()];
    let accounts = [
        account(A, Kind::ClaudePlan),
        account(C, Kind::ChatGptPlan),
        other,
    ];
    let whose = |model| {
        let having = accounts.iter().filter(|a| has_model(a, model, &accounts));
        having.map(|a| a.id).collect::<Vec<_>>()
    };
    assert_eq!(whose("claude-x"), [A]);
    assert_eq!(whose("gpt-x"), [C]);
    assert_eq!(whose("o9"), [C]);
    assert_eq!(whose("glm-5"), [4]);
}

#[test]
fn among_paid_keys_the_one_of_the_models_vendor_comes_first() {
    let accounts = [
        account(A, Kind::ClaudePlan),
        account(4, Kind::OpenAiKey),
        account(P, Kind::AnthropicKey),
    ];
    let used_up = outs(&[(A, limit(10_000_000))]);
    assert_eq!(decide(&claude(), &accounts, &used_up, 1), send(P));
}
