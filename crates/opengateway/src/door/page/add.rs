use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Redirect, Response};
use serde::Deserialize;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use super::html::{Html, fixed, html};
use super::{Owner, Renews, back, command, heading, missing, now_link, page as document};
use crate::book::{Account, Event, Other, SignIn, View};
use crate::decide::{AccountId, Kind};
use crate::door::session::new_id;
use crate::door::{Broken, Door};
use crate::vendor::others::{OFFERED, Offered, READS, UNKNOWN_READS};
use crate::vendor::sign_in::{DEVICE_PAGE, DeviceCode, Problem, pasted};
use crate::words::Text;

pub(super) const UP: &str =
    "curl -fsSL https://raw.githubusercontent.com/minocorp/opengateway/main/up | sh";
const LONGEST_NAME: usize = 12;
const PLAN_NAMES: std::ops::RangeInclusive<char> = 'A'..='O';
const PAID_NAMES: std::ops::RangeInclusive<char> = 'P'..='Z';
// A code of OpenAI is good for fifteen minutes.
const A_SIGN_IN_LASTS: Duration = Duration::from_mins(20);
const AN_ANSWER_IS_QUICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Claude,
    ChatGpt,
    Anthropic,
    OpenAi,
    Other,
}

impl Way {
    const PLANS: [Self; 3] = [Self::Claude, Self::ChatGpt, Self::Other];
    const PAID: [Self; 2] = [Self::Anthropic, Self::OpenAi];

    fn path(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::ChatGpt => "chatgpt",
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Other => "other",
        }
    }

    fn of_path(path: &str) -> Option<Self> {
        Self::PLANS
            .into_iter()
            .chain(Self::PAID)
            .find(|way| way.path() == path)
    }

    fn of(kind: Kind) -> Self {
        match kind {
            Kind::ClaudePlan => Self::Claude,
            Kind::ChatGptPlan => Self::ChatGpt,
            Kind::AnthropicKey => Self::Anthropic,
            Kind::OpenAiKey => Self::OpenAi,
            Kind::OtherPlan | Kind::OtherKey => Self::Other,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Claude => "Claude plan",
            Self::ChatGpt => "ChatGPT plan",
            Self::Anthropic => "Anthropic key",
            Self::OpenAi => "OpenAI key",
            Self::Other => "Another plan",
        }
    }

    fn says(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("works for Claude Code only"),
            Self::ChatGpt => Some("works for Claude Code, Codex and every other program"),
            Self::Other => Some("OpenCode Go, Kimi, MiniMax, Z.ai and others"),
            Self::Anthropic | Self::OpenAi => None,
        }
    }

    fn kind(self) -> Kind {
        match self {
            Self::Claude => Kind::ClaudePlan,
            Self::ChatGpt => Kind::ChatGptPlan,
            Self::Anthropic => Kind::AnthropicKey,
            Self::OpenAi => Kind::OpenAiKey,
            Self::Other => Kind::OtherPlan,
        }
    }

    // What stands before the name of an account.
    fn prefix(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::ChatGpt => "ChatGPT",
            Self::Anthropic => "Anthropic key",
            Self::OpenAi => "OpenAI key",
            Self::Other => "",
        }
    }
}

pub(super) fn choice_list() -> Html {
    let rows = |ways: &[Way]| -> Html {
        let rows: Html = ways
            .iter()
            .map(|way| {
                let says = way.says().map(|says| html("<span>{}</span>", &[&says]));
                html(
                    "<li><a href=\"/admin/add/{}\"><b>{}</b>{}</a></li>",
                    &[&way.path(), &way.title(), &says],
                )
            })
            .collect();
        html("<ul class=\"choices\">{}</ul>", &[&rows])
    };
    html(
        "{}<h2>Paid, only when no plan can answer</h2>{}",
        &[&rows(&Way::PLANS), &rows(&Way::PAID)],
    )
}

pub(super) async fn choices(_: Owner) -> Response {
    let body = html(
        "{}{}<p class=\"summary\">Choose one. The next page shows how to sign in or paste a \
         key.</p>{}",
        &[&now_link(), &heading("Add a plan or key"), &choice_list()],
    );
    document(StatusCode::OK, "Add a plan or key", Renews::Never, &body)
}

// Why a name cannot be given, as a word that can stand in an address.
pub(super) fn check_name(
    view: &View,
    name: &str,
    but: Option<AccountId>,
) -> Result<(), &'static str> {
    let is_a_name = (1..=LONGEST_NAME).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !is_a_name {
        return Err("form");
    }
    let is_taken = view
        .accounts
        .iter()
        .any(|seen| Some(seen.account.id) != but && seen.account.name.eq_ignore_ascii_case(name));
    if is_taken { Err("taken") } else { Ok(()) }
}

pub(super) fn name_problem(wrong: &str) -> &'static str {
    if wrong == "taken" {
        "Another account already has that name."
    } else {
        "A name has up to 12 letters or digits."
    }
}

// The next letter that no account has, nor had: the history still speaks of those.
fn next_name(door: &Door, is_paid: bool) -> anyhow::Result<String> {
    let view = door.book().view();
    let removed: Vec<String> = door
        .book()
        .history
        .read()?
        .happened()?
        .into_iter()
        .filter_map(|happened| {
            if let Event::AccountRemoved { account } = happened.event {
                account.rsplit_once(' ').map(|(_, name)| name.to_owned())
            } else {
                None
            }
        })
        .collect();
    let letters = if is_paid { PAID_NAMES } else { PLAN_NAMES };
    let free = |name: &String| check_name(&view, name, None).is_ok() && !removed.contains(name);
    let found = letters.map(String::from).find(free);
    Ok(found.unwrap_or_else(|| {
        let mut numbered = (2..).map(|n| format!("N{n}"));
        numbered.find(free).unwrap_or_default()
    }))
}

// What a form holds, so that a mistake does not cost what was typed.
#[derive(Debug, Default)]
struct Typed(Vec<(String, String)>);

impl Typed {
    // The last one that was filled in.
    fn get(&self, field: &str) -> &str {
        self.0
            .iter()
            .rev()
            .find(|(name, value)| name == field && !value.trim().is_empty())
            .map_or("", |(_, value)| value.trim())
    }
}

fn named(door: &Door, way: Way, typed: &Typed, wrong: bool) -> anyhow::Result<Html> {
    let name = match typed.get("name") {
        "" => next_name(door, Way::PAID.contains(&way))?,
        name => name.to_owned(),
    };
    let open = wrong.then(|| fixed(" open"));
    Ok(html(
        "<details class=\"named\"{}><summary>It will be called <span>{} <b>{}</b></span>\
         <u>Change</u></summary><input name=\"name\" value=\"{}\" maxlength=\"12\" \
         aria-label=\"Name\"></details>",
        &[&open, &way.prefix(), &name, &name],
    ))
}

fn alert(words: &str) -> Html {
    html("<p class=\"error\" role=\"alert\">{}</p>", &[&words])
}

fn other_fields(typed: &Typed) -> Html {
    let selected = |is: bool| is.then(|| fixed(" selected"));
    let vendors: Html = OFFERED
        .iter()
        .map(|o| {
            html(
                "<option value=\"{}\"{}>{}</option>",
                &[&o.id, &selected(typed.get("vendor") == o.id), &o.name],
            )
        })
        .collect();
    let models: Html = OFFERED
        .iter()
        .map(|o| {
            let options: Html = o
                .models
                .iter()
                .map(|model| {
                    let chosen = typed.get("vendor") == o.id && typed.get("model") == *model;
                    html("<option{}>{}</option>", &[&selected(chosen), model])
                })
                .collect();
            html(
                "<optgroup label=\"{}\" data-vendor=\"{}\">{}</optgroup>",
                &[&o.name, &o.id, &options],
            )
        })
        .collect();
    let paid = (typed.get("paid") == "on").then(|| fixed(" checked"));
    let own_model = (typed.get("vendor") == "address").then(|| typed.get("model"));
    html(
        "<div class=\"field\"><label for=\"vendor\">Vendor</label>\
         <select id=\"vendor\" name=\"vendor\">{}<option value=\"address\"{}>Other address\
         </option></select></div>\
         <div class=\"field\" data-own><label for=\"address\">Address</label>\
         <input id=\"address\" name=\"address\" type=\"url\" placeholder=\"https://\" value=\"{}\">\
         <label class=\"check\"><input type=\"checkbox\" name=\"paid\"{}> Paid per use</label></div>\
         <div class=\"field\" data-offered><label for=\"model\">Steps in with</label>\
         <select id=\"model\" name=\"model\">{}</select></div>\
         <div class=\"field\" data-own><label for=\"own\">Model at that address</label>\
         <input id=\"own\" name=\"model\" autocomplete=\"off\" value=\"{}\"></div>",
        &[
            &vendors,
            &selected(typed.get("vendor") == "address"),
            &typed.get("address"),
            &paid,
            &models,
            &own_model,
        ],
    )
}

// The page on which one way of adding, or of signing in again, is done.
fn render(
    door: &Door,
    way: Way,
    again: Option<&Account>,
    typed: &Typed,
    wrong: Option<&str>,
) -> Result<Response, Broken> {
    let label = again.map(Account::label);
    let title = match &label {
        Some(label) if way == Way::Claude || way == Way::ChatGpt => {
            format!("Sign in to {label} again")
        }
        Some(label) => format!("A new key for {label}"),
        None => way.title().to_owned(),
    };
    let action = again.map_or_else(
        || format!("/admin/add/{}", way.path()),
        |account| format!("/admin/signin/{}", account.id),
    );
    let up = if again.is_some() {
        now_link()
    } else {
        back("/admin/add", "Add a plan or key")
    };
    let alert = wrong.map(alert);
    let name = again
        .is_none()
        .then(|| named(door, way, typed, wrong.is_some()))
        .transpose()?;
    let submit = if again.is_some() { "Sign in" } else { "Add" };
    let form = match way {
        Way::Claude => {
            let which = match &label {
                Some(label) => html("that is {}", &[&Text::default().account(label)]),
                None => fixed("you want to add"),
            };
            html(
                "<form method=\"post\" action=\"{}\"><ol class=\"steps\">\
                 <li><p>On a computer with Claude Code, run</p>{}</li>\
                 <li><p>Sign in with the plan {}, and approve.</p></li>\
                 <li><p><label for=\"token\">Paste what it printed.</label></p>\
                 <textarea id=\"token\" name=\"token\" autocomplete=\"off\" spellcheck=\"false\" \
                 required>{}</textarea>{}{}<p><button>{}</button></p></li></ol></form>\
                 <p class=\"hint\">Is another Claude plan signed in in that browser? Open the page \
                 in a private window.</p><p class=\"hint\">Anthropic made plan sign-ins for its own \
                 programs. It does not say whether you may keep one on your own server, and it can \
                 close an account.</p>",
                &[
                    &action,
                    &command("claude setup-token"),
                    &which,
                    &typed.get("token"),
                    &alert,
                    &name,
                    &submit,
                ],
            )
        }
        // It has no form: see `chatgpt`.
        Way::ChatGpt => html(
            "{}<p class=\"action\"><a class=\"btn\" href=\"{}\">Try again</a></p>",
            &[&alert, &action],
        ),
        Way::Anthropic | Way::OpenAi => {
            let vendor = if way == Way::Anthropic {
                "Anthropic"
            } else {
                "OpenAI"
            };
            html(
                "<form method=\"post\" action=\"{}\" class=\"fields\"><div class=\"field\">\
                 <label for=\"key\">Paste your {} API key</label>\
                 <input id=\"key\" name=\"key\" type=\"password\" autocomplete=\"off\" \
                 value=\"{}\" required>{}</div>{}<p><button>{}</button></p></form>",
                &[&action, &vendor, &typed.get("key"), &alert, &name, &submit],
            )
        }
        Way::Other => {
            let fields = again.is_none().then(|| other_fields(typed));
            let after = again.is_none().then(|| {
                fixed(
                    "<p class=\"hint\">Used after your Claude and ChatGPT plans, before any paid \
                     key.</p>",
                )
            });
            html(
                "<form method=\"post\" action=\"{}\" class=\"fields\">{}<div class=\"field\">\
                 <label for=\"key\">Its key</label><input id=\"key\" name=\"key\" type=\"password\" \
                 autocomplete=\"off\" value=\"{}\" required>{}</div>{}{}<p><button>{}</button></p>\
                 </form>",
                &[
                    &action,
                    &fields,
                    &typed.get("key"),
                    &alert,
                    &after,
                    &name,
                    &submit,
                ],
            )
        }
    };
    let body = html("{}{}{}", &[&up, &heading(&title), &form]);
    Ok(document(StatusCode::OK, &title, Renews::Never, &body))
}

pub(super) async fn form(
    State(door): State<Arc<Door>>,
    owner: Owner,
    Path(kind): Path<String>,
    Query(asked): Query<Code>,
) -> Result<Response, Broken> {
    match Way::of_path(&kind) {
        Some(Way::ChatGpt) => chatgpt(&door, &owner.headers, None, asked.s).await,
        Some(way) => render(&door, way, None, &Typed::default(), None),
        None => Ok(missing()),
    }
}

pub(super) async fn sign_in_form(
    State(door): State<Arc<Door>>,
    owner: Owner,
    Path(id): Path<AccountId>,
    Query(asked): Query<Code>,
) -> Result<Response, Broken> {
    let Some(account) = door.book().account(id) else {
        return Ok(Redirect::to("/admin").into_response());
    };
    match Way::of(account.kind) {
        Way::ChatGpt => chatgpt(&door, &owner.headers, Some(&account), asked.s).await,
        way @ (Way::Claude | Way::Anthropic | Way::OpenAi | Way::Other) => {
            render(&door, way, Some(&account), &Typed::default(), None)
        }
    }
}

fn account_to_try(kind: Kind, sign_in: SignIn, other: Option<Other>) -> Account {
    Account {
        id: 0,
        name: String::new(),
        kind,
        sign_in,
        other,
        paused: false,
    }
}

// Whether the vendor takes what was given. The sentence says why not.
async fn tried(door: &Door, account: &mut Account) -> Result<(), String> {
    let vendors = &door.relay.vendors;
    let checked = match &account.other {
        Some(other) => vendors
            .prove(account, &other.steps_in_with)
            .await
            .map(|()| None),
        None => vendors.check(account).await,
    };
    let vendor = match &account.other {
        Some(other) => other.vendor.as_str(),
        None if matches!(account.kind, Kind::ClaudePlan | Kind::AnthropicKey) => "Anthropic",
        None => "OpenAI",
    };
    match checked {
        Ok(identity) => {
            account.sign_in.identity = identity;
            Ok(())
        }
        Err(unfit) if unfit.problem == Problem::Unreachable => {
            let said = if unfit.words.is_empty() {
                String::new()
            } else {
                format!(" It said: {}", unfit.words)
            };
            Err(format!("{vendor} cannot be reached. Try again.{said}"))
        }
        Err(unfit) => Err(format!("{vendor} refused it: {}", unfit.words)),
    }
}

// The same person's plan is one account, however often it is signed in.
fn there_already(view: &View, new: &Account) -> Option<Arc<Account>> {
    let address = |a: &Account| a.other.as_ref().map(|o| o.address.clone());
    view.accounts
        .iter()
        .map(|seen| &seen.account)
        .find(|account| {
            account.kind == new.kind
                && address(account) == address(new)
                && (account.sign_in.token == new.sign_in.token
                    || new.sign_in.identity.is_some()
                        && account.sign_in.identity == new.sign_in.identity)
        })
        .cloned()
}

fn keep(door: &Door, new: Account, name: &str) -> anyhow::Result<String> {
    let book = door.book();
    if let Some(account) = there_already(&book.view(), &new) {
        book.sign_in_again(account.id, new.sign_in)?;
        return Ok(format!("/admin/added/{}?again=1", account.id));
    }
    let name = if name.is_empty() {
        next_name(door, new.kind.is_paid())?
    } else {
        name.to_owned()
    };
    let account = book.add_account(&name, new.kind, new.sign_in, new.other)?;
    Ok(format!("/admin/added/{}", account.id))
}

// A new sign-in for an account that is there, unless it is somebody else's.
fn replace(
    door: &Door,
    account: &Account,
    mut sign_in: SignIn,
) -> anyhow::Result<Result<String, String>> {
    let (old, new) = (&account.sign_in.identity, &sign_in.identity);
    if old.is_some() && new.is_some() && old != new {
        let label = account.label();
        return Ok(Err(format!(
            "That sign-in is for another plan. Sign in with the plan that is {label}."
        )));
    }
    sign_in.identity = sign_in.identity.or_else(|| old.clone());
    door.book().sign_in_again(account.id, sign_in)?;
    Ok(Ok(format!("/admin?restored={}", account.id)))
}

fn offered(id: &str) -> Option<&'static Offered> {
    OFFERED.iter().find(|offered| offered.id == id)
}

// Another plan as the form describes it, with the kind it is.
async fn described(
    door: &Door,
    typed: &Typed,
    sign_in: &SignIn,
) -> Result<(Kind, Other), &'static str> {
    if let Some(offered) = offered(typed.get("vendor")) {
        let chosen = typed.get("model");
        let model = offered
            .models
            .iter()
            .find(|model| **model == chosen)
            .or_else(|| offered.models.first())
            .copied()
            .unwrap_or_default();
        let other = Other {
            vendor: offered.name.to_owned(),
            address: offered.address.to_owned(),
            models: offered.models.iter().map(|&m| m.to_owned()).collect(),
            steps_in_with: model.to_owned(),
            reads: READS,
        };
        return Ok((Kind::OtherPlan, other));
    }
    let address = typed.get("address").trim_end_matches('/');
    let url = reqwest::Url::parse(address)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"));
    let Some(host) = url.as_ref().and_then(|url| url.host_str()) else {
        return Err("Give the address in full, with https:// in front.");
    };
    let model = typed.get("model");
    if model.is_empty() {
        return Err("Name the model at that address that steps in.");
    }
    let kind = if typed.get("paid") == "on" {
        Kind::OtherKey
    } else {
        Kind::OtherPlan
    };
    let mut other = Other {
        vendor: host.to_owned(),
        address: address.to_owned(),
        models: Vec::new(),
        steps_in_with: model.to_owned(),
        reads: UNKNOWN_READS,
    };
    let account = account_to_try(kind, sign_in.clone(), Some(other.clone()));
    // Not every address has a list, and the one question below is what counts.
    other.models = door
        .relay
        .vendors
        .models(&account)
        .await
        .unwrap_or_default();
    if !other.models.iter().any(|listed| listed == model) {
        other.models.push(model.to_owned());
    }
    Ok((kind, other))
}

fn nothing_pasted(way: Way) -> &'static str {
    match way {
        Way::Claude => "That holds no sign-in. It starts with sk-ant-oat.",
        Way::ChatGpt | Way::Anthropic | Way::OpenAi | Way::Other => "Paste the key.",
    }
}

fn given(way: Way, typed: &Typed) -> Option<SignIn> {
    let field = if way == Way::Claude { "token" } else { "key" };
    pasted(way.kind(), typed.get(field), crate::now())
}

pub(super) async fn add(
    State(door): State<Arc<Door>>,
    _: Owner,
    Path(kind): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, Broken> {
    let Some(way) = Way::of_path(&kind) else {
        return Ok(missing());
    };
    let typed = Typed(fields);
    let again = |wrong: &str| render(&door, way, None, &typed, Some(wrong));
    let Some(sign_in) = given(way, &typed) else {
        return again(nothing_pasted(way));
    };
    let name = typed.get("name");
    if !name.is_empty()
        && let Err(wrong) = check_name(&door.book().view(), name, None)
    {
        return again(name_problem(wrong));
    }
    let mut account = match way {
        Way::Other => match described(&door, &typed, &sign_in).await {
            Ok((kind, other)) => account_to_try(kind, sign_in, Some(other)),
            Err(wrong) => return again(wrong),
        },
        Way::Claude | Way::ChatGpt | Way::Anthropic | Way::OpenAi => {
            account_to_try(way.kind(), sign_in, None)
        }
    };
    if let Err(wrong) = tried(&door, &mut account).await {
        return again(&wrong);
    }
    Ok(Redirect::to(&keep(&door, account, name)?).into_response())
}

pub(super) async fn sign_in(
    State(door): State<Arc<Door>>,
    _: Owner,
    Path(id): Path<AccountId>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, Broken> {
    let Some(account) = door.book().account(id) else {
        return Ok(Redirect::to("/admin").into_response());
    };
    let way = Way::of(account.kind);
    let typed = Typed(fields);
    let again = |wrong: &str| render(&door, way, Some(&account), &typed, Some(wrong));
    let Some(sign_in) = given(way, &typed) else {
        return again(nothing_pasted(way));
    };
    let mut tried_as = account_to_try(account.kind, sign_in, account.other.clone());
    if let Err(wrong) = tried(&door, &mut tried_as).await {
        return again(&wrong);
    }
    match replace(&door, &account, tried_as.sign_in)? {
        Ok(to) => Ok(Redirect::to(&to).into_response()),
        Err(wrong) => again(&wrong),
    }
}

#[derive(Deserialize)]
pub(super) struct Added {
    again: Option<u8>,
    #[serde(default)]
    wrong: String,
}

pub(super) async fn added(
    State(door): State<Arc<Door>>,
    _: Owner,
    Path(id): Path<AccountId>,
    Query(added): Query<Added>,
) -> Response {
    let Some(account) = door.book().account(id) else {
        return Redirect::to("/admin").into_response();
    };
    let label = Text::default().account(&account.label());
    let said = if added.again.is_some() {
        html("That was {} again. It has the new sign-in now.", &[&label])
    } else {
        html(
            "{} is added. It takes part from the next question.",
            &[&label],
        )
    };
    let wrong = (!added.wrong.is_empty()).then(|| alert(name_problem(&added.wrong)));
    let body = html(
        "{}<header class=\"on\"><h1>{}</h1></header>\
         <form method=\"post\" action=\"/admin/account/{}/rename\" class=\"fields\">\
         <input type=\"hidden\" name=\"from\" value=\"added\"><label for=\"name\">Name</label>\
         <div class=\"row\"><input id=\"name\" name=\"name\" value=\"{}\" maxlength=\"12\" \
         required><button class=\"quiet\">Rename</button></div>{}</form>\
         <p class=\"action\"><a class=\"btn\" href=\"/admin\">Done</a></p>",
        &[&now_link(), &said, &account.id, &account.name, &wrong],
    );
    document(StatusCode::OK, "Added", Renews::Never, &body)
}

#[derive(Deserialize)]
pub(super) struct Code {
    s: Option<String>,
}

#[derive(Debug, Clone)]
enum Progress {
    // With what went wrong the last time OpenAI was asked, if anything did.
    Waiting(Option<&'static str>),
    Done(String),
    Failed(String),
}

#[derive(Debug)]
struct Pending {
    code: DeviceCode,
    again: Option<AccountId>,
    progress: Arc<Mutex<Progress>>,
    made: Instant,
    asked: Instant,
    asking: Option<JoinHandle<()>>,
}

// Sign-ins of ChatGPT that wait for their code to be entered.
#[derive(Debug, Default)]
pub(in crate::door) struct SignIns(Mutex<HashMap<String, Pending>>);

fn read<T: Clone>(mutex: &Mutex<T>) -> T {
    mutex.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

async fn ask_once(door: Arc<Door>, code: DeviceCode, again: Option<AccountId>) -> Progress {
    match door
        .relay
        .vendors
        .is_code_entered(&code, crate::now())
        .await
    {
        Ok(None) => Progress::Waiting(None),
        Ok(Some(sign_in)) => {
            let kept = match again.and_then(|id| door.book().account(id)) {
                Some(account) => replace(&door, &account, sign_in),
                None => keep(&door, account_to_try(Kind::ChatGptPlan, sign_in, None), "").map(Ok),
            };
            match kept {
                Ok(Ok(to)) => Progress::Done(to),
                Ok(Err(wrong)) => Progress::Failed(wrong),
                Err(error) => {
                    crate::note(format_args!("cannot keep a sign-in: {error:#}"));
                    Progress::Failed("OpenGateway could not keep it. Its log says why.".into())
                }
            }
        }
        Err(Problem::Unreachable) => {
            Progress::Waiting(Some("OpenAI cannot be reached. This page keeps trying."))
        }
        Err(Problem::Expired) => Progress::Failed("The code has expired.".into()),
        Err(Problem::Refused | Problem::CodesSwitchedOff) => {
            Progress::Failed("OpenAI refused the sign-in.".into())
        }
    }
}

// OpenAI is asked only while somebody has the code in front of them.
async fn go_on(door: &Arc<Door>, id: &str) -> Option<(DeviceCode, Progress)> {
    let (code, progress, asking) = {
        let mut pending = door
            .sign_ins
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let found = pending.get_mut(id)?;
        let is_asking = found
            .asking
            .as_ref()
            .is_some_and(|task| !task.is_finished());
        let is_due = found.asked.elapsed() >= found.code.every
            && matches!(read(&found.progress), Progress::Waiting(_));
        let asking = (is_due && !is_asking).then(|| {
            found.asked = Instant::now();
            let (door, code, again) = (Arc::clone(door), found.code.clone(), found.again);
            let progress = Arc::clone(&found.progress);
            tokio::spawn(async move {
                let next = ask_once(door, code, again).await;
                *progress.lock().unwrap_or_else(PoisonError::into_inner) = next;
            })
        });
        (found.code.clone(), Arc::clone(&found.progress), asking)
    };
    if let Some(mut asking) = asking
        && timeout(AN_ANSWER_IS_QUICK, &mut asking).await.is_err()
        && let Some(found) = door
            .sign_ins
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(id)
    {
        // The browser may give up before OpenAI answers: the question goes on without it.
        found.asking = Some(asking);
    }
    Some((code, read(&progress)))
}

async fn chatgpt(
    door: &Arc<Door>,
    headers: &HeaderMap,
    again: Option<&Account>,
    session: Option<String>,
) -> Result<Response, Broken> {
    let here = again.map_or_else(
        || "/admin/add/chatgpt".to_owned(),
        |account| format!("/admin/signin/{}", account.id),
    );
    let Some(session) = session else {
        // Only a page of this server may make it ask OpenAI for a code.
        let is_foreign = headers
            .get("sec-fetch-site")
            .is_some_and(|site| site == "cross-site");
        if is_foreign {
            return render(door, Way::ChatGpt, again, &Typed::default(), None);
        }
        let code = match door.relay.vendors.ask_for_a_code().await {
            Ok(code) => code,
            Err(problem) => {
                let wrong = match problem {
                    Problem::CodesSwitchedOff => {
                        "ChatGPT has codes switched off. Switch them on there under Settings, \
                         Security, then try again."
                    }
                    Problem::Refused | Problem::Expired => "OpenAI refused to give a code.",
                    Problem::Unreachable => "OpenAI cannot be reached. Try again.",
                };
                return render(door, Way::ChatGpt, again, &Typed::default(), Some(wrong));
            }
        };
        let id = new_id()?;
        let mut pending = door
            .sign_ins
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.retain(|_, p| p.made.elapsed() < A_SIGN_IN_LASTS);
        pending.insert(
            id.clone(),
            Pending {
                code,
                again: again.map(|account| account.id),
                progress: Arc::new(Mutex::new(Progress::Waiting(None))),
                made: Instant::now(),
                asked: Instant::now(),
                asking: None,
            },
        );
        return Ok(Redirect::to(&format!("{here}?s={id}")).into_response());
    };
    let Some((code, progress)) = go_on(door, &session).await else {
        return Ok(Redirect::to(&here).into_response());
    };
    let trouble = match progress {
        Progress::Done(to) => return Ok(Redirect::to(&to).into_response()),
        Progress::Failed(wrong) => {
            return render(door, Way::ChatGpt, again, &Typed::default(), Some(&wrong));
        }
        Progress::Waiting(trouble) => trouble.map(alert),
    };
    let title = again.map_or_else(
        || Way::ChatGpt.title().to_owned(),
        |account| format!("Sign in to {} again", account.label()),
    );
    let up = if again.is_some() {
        now_link()
    } else {
        back("/admin/add", "Add a plan or key")
    };
    let body = html(
        "{}{}{}<ol class=\"steps\"><li><p>Open OpenAI’s page.</p><a class=\"btn quiet\" \
         href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">Open</a></li>\
         <li><p>Enter this code:</p><p class=\"big\">{}</p>\
         <p class=\"hint\" role=\"status\">This page goes on by itself.</p>\
         <noscript><p class=\"hint\">Without scripts, reload it once you have approved.</p>\
         </noscript></li></ol><p class=\"hint\">Is another ChatGPT plan signed in in that \
         browser? Open the page in a private window.</p>",
        &[
            &up,
            &heading(&title),
            &trouble,
            &DEVICE_PAGE,
            &code.user_code,
        ],
    );
    Ok(document(StatusCode::OK, &title, Renews::Itself, &body))
}
