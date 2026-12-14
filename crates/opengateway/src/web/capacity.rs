use serde::Serialize;

use super::view::window_order;
use super::zone::float;
use crate::account::Account;
use crate::display::{Health, health, window_label};
use crate::store::Sample;

const POINTS: i64 = 192;

#[derive(Debug, Serialize)]
pub(super) struct Line {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) left: Option<f64>,
    pub(super) reset_at: Option<i64>,
    pub(super) points: Vec<(i64, Option<f64>)>,
}

pub(super) fn lines(accounts: &[&Account], history: &[Sample], from: i64, now: i64) -> Vec<Line> {
    let usable: Vec<&Account> = accounts
        .iter()
        .copied()
        .filter(|account| !matches!(health(account, now), Health::SignedOut(_)))
        .collect();
    labels(&usable, history)
        .into_iter()
        .map(|label| line(&usable, history, &label, from, now))
        .collect()
}

fn labels(accounts: &[&Account], history: &[Sample]) -> Vec<String> {
    let mut labels: Vec<String> = accounts
        .iter()
        .flat_map(|account| {
            account
                .usage
                .iter()
                .flat_map(|usage| usage.windows.iter().map(|window| window.label.clone()))
                .chain(
                    history
                        .iter()
                        .filter(|sample| sample.account_id == account.id)
                        .map(|sample| sample.label.clone()),
                )
        })
        .collect();
    labels.sort_by(|a, b| window_order(a, b));
    labels.dedup();
    labels
}

fn line(accounts: &[&Account], history: &[Sample], label: &str, from: i64, now: i64) -> Line {
    let tracks: Vec<Vec<&Sample>> = accounts
        .iter()
        .map(|account| {
            history
                .iter()
                .filter(|sample| sample.account_id == account.id && sample.label == label)
                .collect()
        })
        .collect();
    let step = ((now - from) / POINTS).max(1);
    let mut points: Vec<(i64, Option<f64>)> = (0..POINTS)
        .map(|index| from + index * step)
        .map(|at| {
            (
                at,
                average(tracks.iter().filter_map(|track| left_at(track, at))),
            )
        })
        .collect();
    let (left, reset_at) = current(accounts, label, now);
    points.push((now, left));
    Line {
        key: label.to_owned(),
        label: window_label(label),
        left,
        reset_at,
        points,
    }
}

fn left_at(track: &[&Sample], at: i64) -> Option<f64> {
    let sample = track.iter().rev().find(|sample| sample.at <= at)?;
    if sample.reset_at.is_some_and(|reset| reset <= at) {
        return Some(1.0);
    }
    Some((1.0 - sample.used).clamp(0.0, 1.0))
}

fn current(accounts: &[&Account], label: &str, now: i64) -> (Option<f64>, Option<i64>) {
    let mut reset_at: Option<i64> = None;
    let lefts = accounts.iter().filter_map(|account| {
        let window = account
            .usage
            .iter()
            .flat_map(|usage| &usage.windows)
            .find(|window| window.label == label)?;
        match window.reset_at {
            Some(at) if at <= now => Some(1.0),
            Some(at) => {
                reset_at = Some(reset_at.map_or(at, |next| next.min(at)));
                Some((1.0 - window.used).clamp(0.0, 1.0))
            }
            None => Some((1.0 - window.used).clamp(0.0, 1.0)),
        }
    });
    let left = average(lefts);
    (left, reset_at)
}

fn average(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values.fold((0.0, 0_i64), |(sum, count), value| (sum + value, count + 1));
    (count > 0).then(|| sum / float(count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::AccountId;

    fn sample(at: i64, used: f64, reset_at: Option<i64>) -> Sample {
        Sample {
            account_id: AccountId::from_stored("acc_a".to_owned()),
            label: "5h".to_owned(),
            at,
            used,
            reset_at,
        }
    }

    #[test]
    fn left_follows_the_last_reading_and_refills_after_reset() {
        let items = [sample(10, 0.4, Some(50)), sample(80, 0.9, None)];
        let track: Vec<&Sample> = items.iter().collect();
        assert_eq!(left_at(&track, 5), None);
        assert_eq!(left_at(&track, 20), Some(0.6));
        assert_eq!(left_at(&track, 60), Some(1.0));
        assert!(left_at(&track, 90).is_some_and(|left| (left - 0.1).abs() < 1e-9));
    }

    #[test]
    fn average_skips_accounts_without_readings() {
        assert_eq!(average([0.25, 0.75].into_iter()), Some(0.5));
        assert_eq!(average(std::iter::empty()), None);
    }
}
