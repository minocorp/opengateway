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
        let limit = Trouble::Limit {
            until: Some(far),
            window_minutes: Some(300),
            this_model: false,
        };
        book.failed(&call(account.id, crate::now()), limit, None);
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
    book.shut_out(second.id).unwrap();
    assert!(book.whose_key("b").is_none());
}

#[test]
fn history_tells_who_went_where_and_renaming_changes_it() {
    let folder = Folder::new("history");
    let book = Book::open(&folder.0).unwrap();
    let a = book
        .add_account("A", Kind::ClaudePlan, sign_in("a"), None)
        .unwrap();
    let limit = Trouble::Limit {
        until: Some(crate::now() + 3_600_000),
        window_minutes: Some(300),
        this_model: false,
    };
    book.failed(&call(a.id, crate::now()), limit, None);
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
