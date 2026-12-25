mod book;
mod decide;
mod door;
mod relay;
mod vendor;
mod words;

use std::fmt::Display;
use std::io::Write as _;
use std::process::ExitCode;

use axum::http::header::{AsHeaderName, HeaderMap};

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

// The server's own log. Nothing is left to do if stderr is gone too.
fn note(line: impl Display) {
    drop(writeln!(std::io::stderr(), "{line}"));
}

fn header(headers: &HeaderMap, name: impl AsHeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    match door::command(&words) {
        Ok(text) => {
            drop(std::io::stdout().write_all(text.as_bytes()));
            ExitCode::SUCCESS
        }
        Err(error) => {
            note(format_args!("{error:#}"));
            ExitCode::FAILURE
        }
    }
}
