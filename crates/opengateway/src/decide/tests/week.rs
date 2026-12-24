// A week of use in virtual time: six agents, four plans with real budgets, two paid keys, and the
// troubles of a week. The simulated vendors know at every moment who could have answered.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::super::*;
use super::account;

#[derive(Clone, Copy)]
struct Scale {
    length: i64,
    windows: [i64; 2],
    budgets: [[u32; 2]; 4],
    trouble_every: (i64, i64),
    trouble_lasts: (i64, i64),
    think: (i64, i64),
}

const TEN_MINUTES: Scale = Scale {
    length: 600_000,
    windows: [150_000, 600_000],
    budgets: [[420, 1400], [170, 560], [300, 1000], [120, 400]],
    trouble_every: (2_500, 6_500),
    trouble_lasts: (2_000, 10_000),
    think: (170, 670),
};

const REAL: Scale = Scale {
    length: 7 * 24 * HOUR,
    windows: [5 * HOUR, 7 * 24 * HOUR],
    budgets: [[900, 9_000], [450, 4_500], [900, 9_000], [450, 4_500]],
    trouble_every: (30 * MINUTE, 3 * HOUR),
    trouble_lasts: (30 * SECOND, 15 * MINUTE),
    think: (20 * SECOND, 100 * SECOND),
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

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }

    fn between(&mut self, (low, high): (i64, i64)) -> i64 {
        low + i64::try_from(self.next() % (high - low).unsigned_abs()).unwrap()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Healthy,
    SignedOut,
    Silent,
    Overloaded,
    Breaking,
    Banned,
}

#[derive(Clone, Copy)]
struct Plan {
    state: State,
    back_at: i64,
    began: [i64; 2],
    used: [u32; 2],
}

struct World {
    scale: Scale,
    plans: [Plan; 4],
}

impl World {
    fn roll(&mut self, index: usize, now: i64) {
        let plan = &mut self.plans[index];
        for window in 0..2 {
            if now >= plan.began[window] + self.scale.windows[window] {
                plan.began[window] = now;
                plan.used[window] = 0;
            }
        }
        if plan.back_at <= now && plan.state != State::Banned {
            plan.state = State::Healthy;
        }
    }

    fn used_up_until(&self, index: usize) -> Option<i64> {
        let plan = &self.plans[index];
        [1, 0]
            .into_iter()
            .find(|window| plan.used[*window] >= self.scale.budgets[index][*window])
            .map(|window| plan.began[window] + self.scale.windows[window])
    }

    fn is_healthy(&mut self, index: usize, now: i64) -> bool {
        if index >= 4 {
            return true;
        }
        self.roll(index, now);
        self.plans[index].state == State::Healthy && self.used_up_until(index).is_none()
    }

    // The trouble, and whether the answer had already begun.
    fn call(&mut self, index: usize, now: i64) -> Result<(), (Trouble, bool)> {
        if index >= 4 {
            return Ok(());
        }
        self.roll(index, now);
        if let Some(until) = self.used_up_until(index) {
            let trouble = Trouble::Limit {
                until: Some(until),
                window_minutes: None,
                this_model: false,
            };
            return Err((trouble, false));
        }
        let plan = &mut self.plans[index];
        match plan.state {
            State::Healthy => {
                plan.used[0] += 1;
                plan.used[1] += 1;
                Ok(())
            }
            State::Overloaded => Err((Trouble::Outage, false)),
            State::Breaking => Err((Trouble::Outage, true)),
            State::Banned => Err((Trouble::Refused, false)),
            State::SignedOut => Err((Trouble::SignIn, false)),
            State::Silent => Err((Trouble::Silent, false)),
        }
    }
}

#[derive(Default, Debug)]
struct Score {
    turns: u32,
    wrong_stops: u32,
    paid_without_need: u32,
}

const KINDS: [Kind; 6] = [
    Kind::ClaudePlan,
    Kind::ClaudePlan,
    Kind::ChatGptPlan,
    Kind::ChatGptPlan,
    Kind::AnthropicKey,
    Kind::OpenAiKey,
];
const TROUBLE: usize = 6;
const TRIES: usize = 4;

struct Agent {
    is_claude_code: bool,
    turns_left: usize,
    last: Option<AccountId>,
}

fn id(index: usize) -> AccountId {
    AccountId::try_from(index).unwrap()
}

#[expect(clippy::too_many_lines, reason = "one simulated week")]
fn week(seed: u64, scale: Scale) -> Score {
    let mut dice = Dice(seed);
    let mut world = World {
        scale,
        plans: [Plan {
            state: State::Healthy,
            back_at: 0,
            began: [0; 2],
            used: [0; 2],
        }; 4],
    };
    let mut accounts: Vec<Account> = (0..6).map(|i| account(id(i), KINDS[i])).collect();
    let mut outs = Vec::new();
    let mut score = Score::default();
    let mut agents: Vec<Agent> = (0..6)
        .map(|i| Agent {
            is_claude_code: i < 4,
            turns_left: 0,
            last: None,
        })
        .collect();
    let mut queue: BinaryHeap<_> = (0..6).map(|agent| Reverse((0, agent))).collect();
    queue.push(Reverse((dice.between(scale.trouble_every), TROUBLE)));
    let mut unhealthy_at = [i64::MIN / 2; 6];
    let mut is_somebody_banned = false;

    while let Some(Reverse((start, who))) = queue.pop() {
        if start >= scale.length {
            break;
        }
        let observe = |world: &mut World, unhealthy_at: &mut [i64; 6], now: i64| {
            for (index, slot) in unhealthy_at.iter_mut().enumerate() {
                if !world.is_healthy(index, now) {
                    *slot = now;
                }
            }
        };
        if who == TROUBLE {
            let target = dice.below(4);
            let state = match dice.below(10) {
                0..=3 => Some(State::Overloaded),
                4 => Some(State::SignedOut),
                5 => Some(State::Breaking),
                6 if !is_somebody_banned => Some(State::Banned),
                6 | 7 => Some(State::Silent),
                8 => None,
                _ => {
                    outs.retain(|out: &Out| !matches!(out.why, Why::Outage | Why::Silent));
                    None
                }
            };
            let lasts = dice.between(scale.trouble_lasts);
            let plan = &mut world.plans[target];
            match state {
                Some(state) if plan.state != State::Banned => {
                    is_somebody_banned |= state == State::Banned;
                    plan.state = state;
                    plan.back_at = start + lasts;
                }
                Some(_) => {}
                None => plan.used[0] = 0,
            }
            observe(&mut world, &mut unhealthy_at, start);
            queue.push(Reverse((
                start + dice.between(scale.trouble_every),
                TROUBLE,
            )));
            continue;
        }
        observe(&mut world, &mut unhealthy_at, start);
        let agent = &mut agents[who];
        if agent.turns_left == 0 {
            agent.turns_left = 4 + dice.below(16);
            agent.last = None;
        }
        let model = if agent.is_claude_code {
            "claude-x"
        } else {
            "gpt-x"
        };
        let mut now = start;
        let mut answered_by = None;
        'tries: for _ in 0..TRIES {
            let asked_at = now;
            loop {
                let question = Question {
                    model,
                    claude_code: agent.is_claude_code,
                    tokens: 10_000,
                    patience_until: asked_at + 240_000,
                    cannot_read: &[],
                    last: agent.last,
                    called_invalid_by: None,
                };
                let account = match decide(&question, &accounts, &outs, now) {
                    Choice::Wait(until) => {
                        now = until;
                        observe(&mut world, &mut unhealthy_at, now);
                        continue;
                    }
                    Choice::Refuse(_) => break 'tries,
                    Choice::Send { account, knock } => {
                        if knock {
                            knocked(&mut outs, account, now);
                        }
                        account
                    }
                };
                let call = Call {
                    account,
                    model,
                    sent_at: now,
                };
                now += 20;
                let index = usize::try_from(account).unwrap();
                let result = world.call(index, now);
                if index < 4 {
                    accounts[index].ends_at =
                        Some(world.plans[index].began[1] + scale.windows[1]);
                }
                match result {
                    Ok(()) => {
                        answered(&mut outs, &call);
                        answered_by = Some(account);
                        break 'tries;
                    }
                    Err((trouble, has_begun)) => {
                        if trouble == Trouble::Silent {
                            now += 90_000;
                        }
                        record(&mut outs, &call, trouble, now);
                        if has_begun {
                            now += 300;
                            continue 'tries;
                        }
                    }
                }
            }
        }
        observe(&mut world, &mut unhealthy_at, now);
        score.turns += 1;
        let first = if agent.is_claude_code { 0 } else { 2 };
        if let Some(account) = answered_by {
            agent.last = Some(account);
            agent.turns_left -= 1;
            let a_plan_was_free = unhealthy_at[first..4].iter().any(|at| *at < start - MINUTE);
            if account >= 4 && a_plan_was_free {
                score.paid_without_need += 1;
            }
        } else {
            agent.turns_left = 0;
            if unhealthy_at[first..].iter().any(|at| *at < start) {
                score.wrong_stops += 1;
            }
            now += 3_000;
        }
        queue.push(Reverse((now + dice.between(scale.think), who)));
    }
    score
}

#[test]
fn a_week_has_no_needless_stop_and_no_needless_payment() {
    for scale in [TEN_MINUTES, REAL] {
        for seed in 1..=5 {
            let score = week(seed, scale);
            assert!(score.turns > 1_000, "{score:?}");
            assert_eq!(score.wrong_stops, 0, "seed {seed}: {score:?}");
            assert!(
                score.paid_without_need * 100 <= score.turns,
                "seed {seed}: {score:?}"
            );
        }
    }
}
