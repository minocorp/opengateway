use std::path::PathBuf;

use super::*;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("opengateway-{name}-{}", std::process::id()));
        drop(fs::remove_dir_all(&path));
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn sign_in(token: &str) -> SignIn {
    SignIn {
        token: Secret::new(token),
        refresh: Some(Secret::new("refresh")),
        expires_at: Some(1),
        identity: None,
    }
}

fn call(account: AccountId, sent_at: i64) -> Call<'static> {
    Call {
        account,
        model: "claude-x",
        sent_at,
    }
}

fn limit(until: i64) -> Trouble {
    Trouble::Limit {
        until: Some(until),
        window_minutes: Some(300),
        this_model: false,
    }
}

fn answer(account: &str, conversation: &str, left: Option<Left>) -> Answer {
    Answer {
        at: crate::now(),
        computer: "macbook".to_owned(),
        program: "Claude Code".to_owned(),
        conversation: Some(conversation.to_owned()),
        asked: "claude-x".to_owned(),
        answered: None,
        account: account.to_owned(),
        ms: 1_200,
        left,
    }
}

const FIVE_HOURS: Reason = Reason {
    why: Why::Limit,
    window_minutes: Some(300),
};

#[test]
fn everything_that_matters_survives_a_restart() {
    let folder = Folder::new("restart");
    let far = crate::now() + 3_600_000;
    let id = {
        let book = Book::open(&folder.0).unwrap();
        let account = book
            .add_account("A", Kind::ClaudePlan, sign_in("one"), None)
            .unwrap();
        book.renew(account.id, sign_in("two")).unwrap();
        book.add_computer("macbook", Role::Computer, "og_key", Some("Asia/Seoul"))
            .unwrap();
        book.failed(&call(account.id, crate::now()), limit(far), None);
        let asked = Asked {
            computer: "macbook",
            program: "Codex",
            agent: Some("s"),
            conversation: Some("s"),
            model: "claude-x",
        };
        book.belongs(&asked, account.id, 7);
        book.close();
        account.id
    };
    let book = Book::open(&folder.0).unwrap();
    assert_eq!(book.account(id).unwrap().sign_in.token.expose(), "two");
    assert_eq!(book.whose_key("og_key").unwrap().name, "macbook");
    assert!(book.whose_key("og_other").is_none());
    assert_eq!(book.why_out(id, "claude-x"), Some(FIVE_HOURS));
    assert_eq!(book.conversation("s").unwrap().sealed_from, 7);
}

#[test]
fn a_new_key_or_resume_tries_an_account_again_but_no_named_limit() {
    let folder = Folder::new("again");
    let book = Book::open(&folder.0).unwrap();
    let id = book
        .add_account("P", Kind::AnthropicKey, sign_in("one"), None)
        .unwrap()
        .id;
    let is_out = |trouble| {
        book.failed(&call(id, crate::now()), trouble, None);
        book.why_out(id, "claude-x").is_some()
    };
    assert!(is_out(Trouble::NoMoney));
    book.sign_in_again(id, sign_in("two")).unwrap();
    assert_eq!(book.why_out(id, "claude-x"), None);

    assert!(is_out(Trouble::Refused));
    book.pause(id, true).unwrap();
    book.pause(id, false).unwrap();
    assert_eq!(book.why_out(id, "claude-x"), None);

    assert_eq!(book.view().accounts[0].outs[0].why, Why::Refused);

    book.sign_in_again(id, sign_in("three")).unwrap();
    assert!(is_out(Trouble::Limit {
        until: Some(crate::now() + 3_600_000),
        window_minutes: Some(300),
        this_model: false,
    }));
    book.pause(id, true).unwrap();
    book.pause(id, false).unwrap();
    assert_eq!(book.why_out(id, "claude-x"), Some(FIVE_HOURS));
}

#[test]
fn only_one_process_may_use_a_folder() {
    let folder = Folder::new("lock");
    let _first = Book::open(&folder.0).unwrap();
    let second = Book::open(&folder.0).unwrap_err();
    assert!(second.to_string().contains("already running"), "{second}");
}

#[test]
fn a_damaged_or_deleted_history_stops_nothing() {
    let folder = Folder::new("damaged");
    fs::create_dir_all(&folder.0).unwrap();
    let path = folder.0.join("history.db");
    fs::write(&path, "this is no database, but a text of some length").unwrap();
    let book = Book::open(&folder.0).unwrap();
    assert!(folder.0.join("history.db.damaged").exists());
    fs::remove_file(&path).unwrap();
    let empty = book.history.read().unwrap().day(0, i64::MAX).unwrap();
    assert_eq!(empty.questions, 0);
    book.answered(&call(1, 0), answer("Claude A", "one", None));
    book.close();
    let day = book.history.read().unwrap().day(0, i64::MAX).unwrap();
    assert_eq!(day.questions, 1);
}

#[test]
fn nobody_else_on_the_server_can_read_the_files() {
    let folder = Folder::new("private");
    let _book = Book::open(&folder.0).unwrap();
    for file in fs::read_dir(&folder.0).unwrap() {
        let file = file.unwrap();
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{:?}", file.file_name());
    }
}

#[test]
fn secrets_never_show_in_debug_output() {
    assert!(!format!("{:?}", sign_in("sk-ant-secret")).contains("sk-ant"));
}

#[test]
fn a_second_computer_of_the_same_name_gets_a_number() {
    let folder = Folder::new("names");
    let book = Book::open(&folder.0).unwrap();
    let add = |key| {
        book.add_computer("macbook", Role::Computer, key, None)
            .unwrap()
    };
    assert_eq!(add("a").name, "macbook");
    let second = add("b");
    assert_eq!(second.name, "macbook 2");
    for computer in ["macbook", "macbook 2"] {
        let asked = Asked {
            computer,
            program: "Codex",
            agent: Some(computer),
            conversation: None,
            model: "gpt-x",
        };
        book.asks(&asked, Doing::Asking);
    }
    book.shut_out(second.id).unwrap();
    assert!(book.whose_key("b").is_none());
    let working = book.view().working;
    assert_eq!(working.len(), 1);
    assert_eq!(working[0].computer, "macbook");
}

#[test]
fn history_tells_who_went_where_and_renaming_changes_it() {
    let folder = Folder::new("history");
    let book = Book::open(&folder.0).unwrap();
    let a = book
        .add_account("A", Kind::ClaudePlan, sign_in("a"), None)
        .unwrap();
    let far = crate::now() + 3_600_000;
    book.failed(&call(a.id, crate::now()), limit(far), None);
    let left = Left {
        account: "Claude A".to_owned(),
        why: Some(FIVE_HOURS),
    };
    for conversation in ["one", "two"] {
        let answer = answer("Claude B", conversation, Some(left.clone()));
        book.answered(&call(99, 0), answer);
    }
    book.rename(a.id, "work").unwrap();
    book.close();
    let reader = book.history.read().unwrap();
    let happened = reader.happened().unwrap();
    let went_out = happened
        .iter()
        .find(|h| matches!(&h.event, Event::WentOut { account, .. } if account == "Claude work"))
        .unwrap();
    assert_eq!(went_out.agents.len(), 2);
    let day = reader.day(0, i64::MAX).unwrap();
    assert_eq!((day.questions, day.moved, day.failed), (2, 2, 0));
    let answers = reader.answers(i64::MAX, 10, |_| true).unwrap();
    assert_eq!(answers[0].left.as_ref().unwrap().account, "Claude work");
}

#[test]
fn an_account_that_is_gone_takes_its_troubles_along() {
    let folder = Folder::new("gone");
    let book = Book::open(&folder.0).unwrap();
    let far = crate::now() + 3_600_000;
    let [a, b] = ["A", "B"].map(|name| {
        let account = book.add_account(name, Kind::ClaudePlan, sign_in(name), None);
        let id = account.unwrap().id;
        book.failed(&call(id, crate::now()), limit(far), None);
        id
    });
    book.remove_account(a).unwrap();
    assert!(book.account(a).is_none());
    assert_eq!(book.why_out(a, "claude-x"), None);
    assert_eq!(book.why_out(b, "claude-x"), Some(FIVE_HOURS));
    book.close();
    drop(book);
    let book = Book::open(&folder.0).unwrap();
    assert!(book.account(a).is_none() && book.account(b).is_some());
}

#[test]
fn a_new_sign_in_ends_a_refused_one_and_no_limit() {
    let folder = Folder::new("again");
    let book = Book::open(&folder.0).unwrap();
    let far = crate::now() + 3_600_000;
    let [a, b, c] = ["A", "B", "C"].map(|name| {
        let account = book.add_account(name, Kind::ClaudePlan, sign_in(name), None);
        account.unwrap().id
    });
    book.failed(&call(a, crate::now()), Trouble::SignIn, None);
    book.failed(&call(b, crate::now()), Trouble::Refused, None);
    book.failed(&call(c, crate::now()), limit(far), None);
    for id in [a, c] {
        book.sign_in_again(id, sign_in("new")).unwrap();
    }
    let why = |id| book.why_out(id, "claude-x").map(|reason| reason.why);
    assert_eq!(why(a), None);
    assert_eq!(why(b), Some(Why::Refused));
    assert_eq!(why(c), Some(Why::Limit));
}

fn zone_of(book: &Book, key: &str) -> Option<String> {
    book.whose_key(key).unwrap().zone
}

#[test]
fn what_the_owner_did_survives_a_restart() {
    let folder = Folder::new("owner");
    let (a, computer) = {
        let book = Book::open(&folder.0).unwrap();
        let account = book.add_account("A", Kind::ClaudePlan, sign_in("a"), None);
        let id = account.unwrap().id;
        book.rename(id, "work").unwrap();
        book.pause(id, true).unwrap();
        let computer = book.add_computer("macbook", Role::Computer, "old", None);
        let computer = computer.unwrap();
        book.join_again(&computer, "new", None).unwrap();
        let other = book.add_computer("other", Role::Computer, "k", Some("Europe/Paris"));
        book.is_in_zone(computer.id, "Asia/Seoul").unwrap();
        assert_eq!(zone_of(&book, "new").as_deref(), Some("Asia/Seoul"));
        assert_eq!(zone_of(&book, "k"), other.unwrap().zone);
        book.is_reached_at("http://gate:8787").unwrap();
        for extra_until in [None, Some(7)] {
            let shares = Shares {
                windows: Vec::new(),
                extra_until,
                seen_at: crate::now(),
            };
            book.saw(id, shares);
        }
        book.close();
        (id, computer.id)
    };
    let book = Book::open(&folder.0).unwrap();
    let account = book.account(a).unwrap();
    assert_eq!((account.name.as_str(), account.paused), ("work", true));
    assert!(book.whose_key("old").is_none());
    assert_eq!(book.whose_key("new").unwrap().id, computer);
    assert_eq!(zone_of(&book, "new").as_deref(), Some("Asia/Seoul"));
    let view = book.view();
    assert_eq!(view.address.as_deref(), Some("http://gate:8787"));
    assert_eq!(view.computers.len(), 2);
    let shares = view.accounts[0].shares.as_ref().unwrap();
    assert_eq!(shares.extra_until, Some(7));
}

#[test]
fn a_refused_sign_in_is_shown_until_it_is_repaired() {
    let out = |why| Out {
        account: 1,
        model: None,
        until: 100,
        why,
        time_is_named: false,
        window_minutes: None,
        since: 0,
        times: 0,
        knocked_at: 0,
        knocks: 0,
    };
    for (why, stands) in [
        (Why::SignIn, true),
        (Why::Refused, true),
        (Why::Limit, false),
        (Why::Outage, false),
    ] {
        assert!(still_stands(&out(why), 50));
        assert_eq!(still_stands(&out(why), 200), stands, "{why:?}");
    }
}

#[test]
fn an_agent_is_shown_while_it_may_still_be_at_work() {
    let folder = Folder::new("working");
    let book = Book::open(&folder.0).unwrap();
    let asks = |agent, doing| {
        let asked = Asked {
            computer: "macbook",
            program: "Codex",
            agent: Some(agent),
            conversation: Some(agent),
            model: "gpt-x",
        };
        book.asks(&asked, doing);
    };
    asks("thinks", Doing::Asking);
    book.has_asked("thinks");
    asks("stopped", Doing::Stopped);
    book.has_asked("stopped");
    let after = |time: i64| {
        let mut state = locked(&book.state);
        state.forget_finished_agents(crate::now() + time);
        let mut shown: Vec<_> = state.working.keys().cloned().collect();
        shown.sort_unstable();
        shown
    };
    assert_eq!(after(4 * 60_000), ["stopped", "thinks"]);
    assert_eq!(after(6 * 60_000), ["stopped"]);
    assert_eq!(after(11 * 3_600_000), ["stopped"]);
    assert_eq!(after(13 * 3_600_000), [] as [String; 0]);
}

#[test]
fn one_question_knocks_and_the_next_ones_do_not() {
    let folder = Folder::new("knock");
    let book = Book::open(&folder.0).unwrap();
    let [a, c] = [("A", Kind::ClaudePlan), ("C", Kind::ChatGptPlan)].map(|(name, kind)| {
        let account = book.add_account(name, kind, sign_in(name), None);
        account.unwrap().id
    });
    let far = crate::now() + 3_600_000;
    book.failed(&call(a, crate::now()), limit(far), None);
    locked(&book.state).outs[0].knocked_at -= 60_000;
    let question = Question {
        model: "claude-x",
        claude_code: true,
        tokens: 1,
        patience_until: 0,
        cannot_read: &[],
        last: None,
        called_invalid_by: None,
    };
    let send = |account, knock| Choice::Send { account, knock };
    // Counting tokens only looks.
    assert_eq!(book.choose(&question, false), send(a, true));
    assert_eq!(book.choose(&question, true), send(a, true));
    assert_eq!(book.choose(&question, true), send(c, false));
}

#[test]
fn a_conversation_is_forgotten_a_month_after_its_last_question() {
    let folder = Folder::new("forgotten");
    let book = Book::open(&folder.0).unwrap();
    let begin = |id: &str| {
        let asked = Asked {
            computer: "macbook",
            program: "Codex",
            agent: None,
            conversation: Some(id),
            model: "gpt-x",
        };
        book.belongs(&asked, 1, 0);
    };
    for id in 1..FORGOTTEN_EVERY {
        begin(&id.to_string());
    }
    for (id, days) in [("1", 31), ("2", 29)] {
        let mut state = locked(&book.state);
        let known = state.conversations.get_mut(id).unwrap();
        known.used_at -= days * 86_400_000;
    }
    begin("last");
    assert!(book.conversation("1").is_none());
    assert!(book.conversation("2").is_some() && book.conversation("last").is_some());
}

#[test]
fn a_limit_that_an_answer_ended_does_not_come_back_with_a_restart() {
    let folder = Folder::new("ended");
    let id = {
        let book = Book::open(&folder.0).unwrap();
        let account = book.add_account("A", Kind::ClaudePlan, sign_in("a"), None);
        let id = account.unwrap().id;
        let far = crate::now() + 3_600_000;
        book.failed(&call(id, crate::now()), limit(far), None);
        let after = call(id, crate::now() + 1);
        book.answered(&after, answer("Claude A", "one", None));
        book.close();
        id
    };
    let book = Book::open(&folder.0).unwrap();
    assert_eq!(book.why_out(id, "claude-x"), None);
}
