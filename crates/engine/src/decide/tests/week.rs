// A week of use against `decide` and `record` in virtual time, with the troubles of the lab's
// week.mjs. `cargo test -p engine --release week -- --ignored --nocapture` prints the comparison.
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::Write as _;

use super::super::*;
use super::account;

#[derive(Clone, Copy)]
#[expect(clippy::struct_excessive_bools, reason = "independent troubles")]
struct Scale {
    length: i64,
    window5h: i64,
    window7d: i64,
    caps: [(u32, u32); 4],
    trouble_every: (i64, i64),
    trouble_lasts: (i64, i64),
    think: (i64, i64),
    client_patience: i64,
    healthy_for: i64,
    // A and B are tokens with nothing to renew them with: a refused sign-in lasts.
    plain: bool,
    hangs: bool,
    // The paid keys run out of money now and then. Only at real scale do the waits of the rules fit.
    broke_keys: bool,
    paid_keys: bool,
}

const LAB: Scale = Scale {
    length: 600_000,
    window5h: 150_000,
    window7d: 600_000,
    caps: [(420, 1400), (170, 560), (300, 1000), (120, 400)],
    trouble_every: (2_500, 6_500),
    trouble_lasts: (2_000, 10_000),
    think: (170, 670),
    client_patience: 20_000,
    healthy_for: 60_000,
    plain: false,
    hangs: false,
    broke_keys: false,
    paid_keys: true,
};

// Real windows: six agents that each ask every 20 to 100 seconds, day and night, for a week.
const REAL: Scale = Scale {
    length: 7 * 86_400_000,
    window5h: 5 * 3_600_000,
    window7d: 7 * 86_400_000,
    caps: [(900, 9_000), (450, 4_500), (900, 9_000), (450, 4_500)],
    trouble_every: (1_800_000, 10_800_000),
    trouble_lasts: (30_000, 900_000),
    think: (20_000, 100_000),
    client_patience: 300_000,
    healthy_for: 60_000,
    plain: false,
    hangs: false,
    broke_keys: false,
    paid_keys: true,
};

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn between(&mut self, (low, high): (i64, i64)) -> i64 {
        low + i64::try_from(self.next() % (high - low).max(1).unsigned_abs()).unwrap_or(0)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ok,
    Unauthorized,
    Silent,
    Overloaded,
    Breaking,
    Banned,
}

#[derive(Clone, Copy)]
struct Plan {
    state: State,
    // A silence of one model only.
    one_model: bool,
    back_at: i64,
    from: [i64; 2],
    used: [u32; 2],
}

struct World {
    scale: Scale,
    plans: [Plan; 4],
    // The paid keys are out of money until then.
    broke_until: [i64; 2],
}

impl World {
    fn roll(&mut self, index: usize, now: i64) {
        let windows = [self.scale.window5h, self.scale.window7d];
        let Some(plan) = self.plans.get_mut(index) else {
            return;
        };
        for ((from, used), window) in plan.from.iter_mut().zip(&mut plan.used).zip(windows) {
            if now >= *from + window {
                *from = now;
                *used = 0;
            }
        }
        if plan.back_at <= now && plan.state != State::Banned {
            plan.state = State::Ok;
        }
    }

    fn spent_until(&self, index: usize) -> Option<i64> {
        let plan = self.plans.get(index)?;
        let (cap5h, cap7d) = *self.scale.caps.get(index)?;
        if plan.used[1] >= cap7d {
            Some(plan.from[1] + self.scale.window7d)
        } else if plan.used[0] >= cap5h {
            Some(plan.from[0] + self.scale.window5h)
        } else {
            None
        }
    }

    fn healthy(&mut self, now: i64) -> [bool; 6] {
        let mut healthy = [true; 6];
        for (index, slot) in healthy.iter_mut().take(4).enumerate() {
            self.roll(index, now);
            *slot = self.plans.get(index).is_some_and(|p| p.state == State::Ok)
                && self.spent_until(index).is_none();
        }
        for (slot, broke) in healthy.iter_mut().skip(4).zip(self.broke_until) {
            *slot = broke <= now;
        }
        healthy
    }

    // The vendor's answer: nothing is wrong, or the trouble, and whether it came after content.
    fn call(&mut self, index: usize, model: &str, now: i64) -> Option<(Trouble, bool)> {
        self.roll(index, now);
        if index >= 4 {
            let broke = self.broke_until.get(index - 4).is_some_and(|t| *t > now);
            return broke.then_some((Trouble::NoMoney, false));
        }
        if let Some(until) = self.spent_until(index) {
            return Some((
                Trouble::Limit {
                    until: Some(until),
                    model_only: false,
                },
                false,
            ));
        }
        let plan = self.plans.get_mut(index)?;
        match plan.state {
            State::Ok => {
                plan.used[0] += 1;
                plan.used[1] += 1;
                None
            }
            State::Overloaded => Some((Trouble::Outage, false)),
            State::Breaking => Some((Trouble::Outage, true)),
            State::Banned => Some((Trouble::Banned, false)),
            State::Unauthorized => Some((Trouble::SignIn, false)),
            State::Silent if plan.one_model && model.ends_with("small") => None,
            State::Silent => Some((Trouble::Hung, false)),
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Score {
    turns: u64,
    wrong: u64,
    fair: u64,
    paid: u64,
    wasted: u64,
    // Claude Code answered by a ChatGPT plan: translated, and the cache is lost.
    crossed: u64,
    failed_calls: u64,
    retried: u64,
    held_seconds: u64,
}

impl Score {
    fn add(&mut self, other: Self) {
        self.turns += other.turns;
        self.wrong += other.wrong;
        self.fair += other.fair;
        self.paid += other.paid;
        self.wasted += other.wasted;
        self.crossed += other.crossed;
        self.failed_calls += other.failed_calls;
        self.retried += other.retried;
        self.held_seconds += other.held_seconds;
    }
}

struct Agent {
    claude: bool,
    left: u32,
    last: Option<String>,
}

fn accounts() -> Vec<Account> {
    vec![
        account("A", Vendor::Anthropic, Billing::Plan),
        account("B", Vendor::Anthropic, Billing::Plan),
        account("C", Vendor::OpenAi, Billing::Plan),
        account("D", Vendor::OpenAi, Billing::Plan),
        account("P", Vendor::Anthropic, Billing::Key),
        account("Q", Vendor::OpenAi, Billing::Key),
    ]
}

#[expect(clippy::too_many_lines, reason = "one simulated week")]
fn week(seed: u64, scale: Scale, rules: &Rules) -> Score {
    let mut dice = Dice(seed);
    let mut world = World {
        scale,
        plans: [Plan {
            state: State::Ok,
            one_model: false,
            back_at: 0,
            from: [0, 0],
            used: [0, 0],
        }; 4],
        broke_until: [0; 2],
    };
    let mut accounts = accounts();
    if !scale.paid_keys {
        accounts.truncate(4);
    }
    let mut outs = Vec::new();
    let mut score = Score::default();
    let mut agents: Vec<Agent> = (0..6)
        .map(|i| Agent {
            claude: i < 4,
            left: 0,
            last: None,
        })
        .collect();
    // 0..6 are the agents' next turns, 6 is the next trouble.
    let mut queue: BinaryHeap<Reverse<(i64, usize)>> = (0..6).map(|i| Reverse((0, i))).collect();
    queue.push(Reverse((dice.between(scale.trouble_every), 6)));
    // When each account was last not healthy.
    let mut last_bad = [i64::MIN / 2; 6];
    let mut banned = false;

    while let Some(Reverse((start, who))) = queue.pop() {
        if start >= scale.length {
            break;
        }
        let observe = |world: &mut World, last_bad: &mut [i64; 6], at: i64| {
            for (slot, ok) in last_bad.iter_mut().zip(world.healthy(at)) {
                if !ok {
                    *slot = at;
                }
            }
        };
        observe(&mut world, &mut last_bad, start);
        if who == 6 {
            let target = usize::try_from(dice.next() % 4).unwrap_or(0);
            let kind = dice.next() % 10;
            let lasts = dice.between(scale.trouble_lasts);
            if scale.broke_keys
                && dice.next().is_multiple_of(8)
                && let Some(broke) = world.broke_until.get_mut(target % 2)
            {
                *broke = start + lasts * 4;
            } else if let Some(plan) = world.plans.get_mut(target)
                && plan.state != State::Banned
            {
                match kind {
                    // Where there is something to renew with, a 401 is cured unseen.
                    4 if scale.plain && target < 2 => {
                        plan.state = State::Unauthorized;
                        plan.back_at = start + lasts;
                    }
                    4 => {}
                    7 if scale.hangs => {
                        plan.state = State::Silent;
                        plan.one_model = dice.next().is_multiple_of(2);
                        plan.back_at = start + lasts;
                    }
                    6 if !banned => {
                        plan.state = State::Banned;
                        banned = true;
                    }
                    8 => plan.used[0] = 0,
                    9 => {
                        outs.clear();
                        for a in &mut accounts {
                            a.week_ends = None;
                        }
                    }
                    5 => {
                        plan.state = State::Breaking;
                        plan.back_at = start + lasts;
                    }
                    _ => {
                        plan.state = State::Overloaded;
                        plan.back_at = start + lasts;
                    }
                }
            }
            observe(&mut world, &mut last_bad, start);
            queue.push(Reverse((start + dice.between(scale.trouble_every), 6)));
            continue;
        }
        let Some(agent) = agents.get_mut(who) else {
            continue;
        };
        if agent.left == 0 {
            agent.left = 4 + u32::try_from(dice.next() % 16).unwrap_or(0);
            agent.last = None;
        }
        let model = match (agent.claude, who) {
            (true, 3) => "claude-small",
            (true, _) => "claude-x",
            (false, _) => "gpt-x",
        };
        let mut now = start;
        let mut answered_by = None;
        for attempt in 0..4 {
            if attempt == 1 {
                score.retried += 1;
            }
            let asked_at = now;
            let outcome = loop {
                let question = Question {
                    model,
                    claude_code: agent.claude,
                    tokens: 10_000,
                    asked_at,
                    patience_until: asked_at + rules.wait_limit,
                    excluded: &[],
                    last: agent.last.as_deref(),
                    refused: None,
                };
                match decide(&question, &accounts, &outs, rules, now) {
                    Choice::Wait(until) if until - asked_at < scale.client_patience => {
                        score.held_seconds += (until - now).unsigned_abs() / 1000;
                        now = until;
                        observe(&mut world, &mut last_bad, now);
                    }
                    Choice::Wait(_) | Choice::Refuse(_) => break None,
                    Choice::Send { account, probe } => {
                        if probe {
                            probed(&mut outs, account, now);
                        }
                        let sent_at = now;
                        now += 20;
                        let result = world.call(account, model, now);
                        if matches!(result, Some((Trouble::Hung, _))) {
                            now += 90_000;
                        }
                        if let Some(a) = accounts.get_mut(account)
                            && account < 4
                        {
                            a.week_ends =
                                world.plans.get(account).map(|p| p.from[1] + scale.window7d);
                        }
                        match result {
                            None => {
                                answered(&mut outs, account, model, sent_at);
                                break Some((account, true));
                            }
                            Some((trouble, after_content)) => {
                                score.failed_calls += 1;
                                let call = Failed {
                                    account,
                                    model,
                                    sent_at,
                                };
                                record(&mut outs, &call, trouble, rules, now);
                                if after_content {
                                    break Some((account, false));
                                }
                            }
                        }
                    }
                }
            };
            observe(&mut world, &mut last_bad, now);
            match outcome {
                Some((account, true)) => {
                    answered_by = Some(account);
                    break;
                }
                // Refused: the real clients do not ask again.
                None => break,
                Some((_, false)) => now += 300,
            }
        }
        score.turns += 1;
        let may: &[usize] = if agent.claude {
            &[0, 1, 2, 3, 4, 5]
        } else {
            &[2, 3, 4, 5]
        };
        if let Some(account) = answered_by {
            agent.last = accounts.get(account).map(|a| a.name.clone());
            agent.left -= 1;
            if agent.claude && (2..4).contains(&account) {
                score.crossed += 1;
            }
            if account >= 4 {
                score.paid += 1;
                let plans = if agent.claude { 0..4 } else { 2..4 };
                if plans.into_iter().any(|p| {
                    last_bad
                        .get(p)
                        .is_some_and(|bad| *bad < start - scale.healthy_for)
                }) {
                    score.wasted += 1;
                }
            }
        } else {
            agent.left = 0;
            if may
                .iter()
                .filter(|a| **a < accounts.len())
                .any(|a| last_bad.get(*a).is_some_and(|bad| *bad < start))
            {
                score.wrong += 1;
            } else {
                score.fair += 1;
            }
            now += 3_000;
        }
        queue.push(Reverse((now + dice.between(scale.think), who)));
    }
    score
}

#[test]
fn a_week_has_no_wrong_stop() {
    for seed in 1..=3 {
        let score = week(seed, LAB, &Rules::default());
        assert!(score.wrong <= 1, "seed {seed}: {} wrong stops", score.wrong);
        assert!(score.wasted * 100 <= score.turns, "seed {seed}");
        let plain = week(seed, Scale { plain: true, ..LAB }, &Rules::default());
        assert!(
            plain.wrong <= 1,
            "seed {seed}: {} with plain tokens",
            plain.wrong
        );
    }
}

#[test]
#[ignore = "prints the comparison of rules and numbers"]
fn week_compared() {
    let base = Rules::default;
    let flat = || Rules {
        outage: (5_000, 5_000),
        hung: (60_000, 60_000),
        ..base()
    };
    let variants: Vec<(&str, Rules)> = vec![
        ("default (doubling)", base()),
        ("flat 5 s, 60 s", flat()),
        (
            "flat 30 s, 60 s",
            Rules {
                outage: (30_000, 30_000),
                ..flat()
            },
        ),
        (
            "outage 1 s..60 s",
            Rules {
                outage: (1_000, 60_000),
                ..base()
            },
        ),
        (
            "outage 60 s..1 h",
            Rules {
                outage: (60_000, 3_600_000),
                ..base()
            },
        ),
        (
            "refused flat 1 min",
            Rules {
                refused: (60_000, 60_000),
                ..base()
            },
        ),
        (
            "refused flat 1 h",
            Rules {
                refused: (3_600_000, 3_600_000),
                ..base()
            },
        ),
        (
            "unnamed 1 min",
            Rules {
                unnamed: 60_000,
                ..base()
            },
        ),
        (
            "unnamed 1 h",
            Rules {
                unnamed: 3_600_000,
                ..base()
            },
        ),
        (
            "probe off",
            Rules {
                probe_every: i64::MAX / 4,
                probe_other_vendor: i64::MAX / 4,
                ..base()
            },
        ),
        (
            "probe 10 s",
            Rules {
                probe_every: 10_000,
                ..base()
            },
        ),
        (
            "probe 5 min",
            Rules {
                probe_every: 300_000,
                ..base()
            },
        ),
        (
            "probe 45 s fixed",
            Rules {
                probe_most: 45_000,
                ..base()
            },
        ),
        (
            "hang: model, 60 s",
            Rules {
                hung_per_model: true,
                hung: (60_000, 60_000),
                ..base()
            },
        ),
        (
            "probe up to 2 min",
            Rules {
                probe_most: 120_000,
                ..base()
            },
        ),
        (
            "probe up to 5 min",
            Rules {
                probe_most: 300_000,
                ..base()
            },
        ),
        ("no blip wait", Rules { blip: 0, ..base() }),
        (
            "blip 30 s",
            Rules {
                blip: 30_000,
                ..base()
            },
        ),
        (
            "other vendor 45 s",
            Rules {
                probe_other_vendor: 45_000,
                ..base()
            },
        ),
        (
            "other vendor 1 h",
            Rules {
                probe_other_vendor: 3_600_000,
                ..base()
            },
        ),
        (
            "no waiting",
            Rules {
                wait_limit: 0,
                ..base()
            },
        ),
        (
            "wait 60 s",
            Rules {
                wait_limit: 60_000,
                ..base()
            },
        ),
        (
            "wait 15 min",
            Rules {
                wait_limit: 900_000,
                ..base()
            },
        ),
        (
            "not sticky",
            Rules {
                sticky: false,
                ..base()
            },
        ),
        (
            "not soonest",
            Rules {
                soonest: false,
                ..base()
            },
        ),
    ];
    let mut out = std::io::stdout().lock();
    let scales = [
        ("lab", LAB, 200u64),
        (
            "lab, A and B plain tokens",
            Scale { plain: true, ..LAB },
            200,
        ),
        (
            "real, with hangs",
            Scale {
                plain: true,
                hangs: true,
                broke_keys: true,
                ..REAL
            },
            20,
        ),
        (
            "real, with hangs, no paid keys",
            Scale {
                plain: true,
                hangs: true,
                paid_keys: false,
                ..REAL
            },
            20,
        ),
    ];
    for (scale_name, scale, seeds) in scales {
        writeln!(out, "\n{scale_name}, {seeds} seeds, sums").unwrap();
        writeln!(
            out,
            "{:<20} {:>9} {:>6} {:>6} {:>8} {:>7} {:>8} {:>9} {:>8} {:>8}",
            "rules",
            "turns",
            "wrong",
            "fair",
            "paid",
            "wasted",
            "crossed",
            "failed",
            "retried",
            "held s"
        )
        .unwrap();
        for (name, rules) in &variants {
            let mut sum = Score::default();
            for seed in 1..=seeds {
                sum.add(week(seed, scale, rules));
            }
            writeln!(
                out,
                "{name:<20} {:>9} {:>6} {:>6} {:>8} {:>7} {:>8} {:>9} {:>8} {:>8}",
                sum.turns,
                sum.wrong,
                sum.fair,
                sum.paid,
                sum.wasted,
                sum.crossed,
                sum.failed_calls,
                sum.retried,
                sum.held_seconds
            )
            .unwrap();
        }
    }
}
