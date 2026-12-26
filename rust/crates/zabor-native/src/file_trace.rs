use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const MAX_DEPTH: usize = 8;
const MAX_VALUE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Phase {
    Binary,
    Receive,
    Append,
    CacheFlush,
    CacheMetadata,
    Projection,
    AccountRead,
    AccountAction,
    Continuation,
    Session,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Action {
    Ready,
    Read,
    Open,
    SendText,
    MarkRead,
    Delete,
    Clear,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Step {
    Admission,
    Native,
    Network,
    Projection,
    Connection,
    ViewClone,
    Publication,
    Reply,
    Idle,
}

struct Active {
    token: u64,
    phase: Phase,
    started: Instant,
    action: Action,
    step: Step,
    step_started: Instant,
}

#[derive(Default)]
struct State {
    next: u64,
    active: Vec<Active>,
    samples: [u64; 10],
    max_us: [u64; 10],
    total_us: [u64; 10],
    projection_samples: [u64; 3],
    projection_max_us: [u64; 3],
    projection_total_us: [u64; 3],
    saturated: bool,
}

#[derive(Default)]
pub(crate) struct FileTrace(Mutex<State>);

pub(crate) struct Span {
    trace: Arc<FileTrace>,
    token: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    active: Phase,
    parent: Phase,
    action: Action,
    step: Step,
    elapsed_ms: u64,
    samples: [u64; 10],
    max_us: [u64; 10],
    total_us: [u64; 10],
    projection_samples: [u64; 3],
    projection_max_us: [u64; 3],
    projection_total_us: [u64; 3],
    saturated: bool,
}

fn milliseconds(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(MAX_VALUE)) as u64
}

impl State {
    fn finish_projection(&mut self, step: Step, started: Instant, now: Instant) {
        let index = match step {
            Step::Connection => 0,
            Step::ViewClone => 1,
            Step::Publication => 2,
            _ => return,
        };
        let elapsed = now
            .saturating_duration_since(started)
            .as_micros()
            .min(u128::from(MAX_VALUE)) as u64;
        self.projection_samples[index] = self.projection_samples[index]
            .saturating_add(1)
            .min(MAX_VALUE);
        self.projection_max_us[index] = self.projection_max_us[index].max(elapsed);
        self.projection_total_us[index] = self.projection_total_us[index]
            .saturating_add(elapsed)
            .min(MAX_VALUE);
    }
}

impl FileTrace {
    pub(crate) fn enter(self: &Arc<Self>, phase: Phase) -> Span {
        self.enter_with(phase, Action::Idle, Step::Idle)
    }

    pub(crate) fn enter_account(self: &Arc<Self>, action: Action) -> Span {
        let phase = if matches!(action, Action::Ready | Action::Read) {
            Phase::AccountRead
        } else {
            Phase::AccountAction
        };
        self.enter_with(phase, action, Step::Admission)
    }

    fn enter_with(self: &Arc<Self>, phase: Phase, action: Action, step: Step) -> Span {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let token =
            if phase == Phase::Idle || state.active.len() >= MAX_DEPTH || state.next >= MAX_VALUE {
                state.saturated = true;
                None
            } else {
                state.next += 1;
                let token = state.next;
                let started = Instant::now();
                state.active.push(Active {
                    token,
                    phase,
                    started,
                    action,
                    step,
                    step_started: started,
                });
                Some(token)
            };
        Span {
            trace: self.clone(),
            token,
        }
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        let state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let active = state.active.last();
        let account = state
            .active
            .iter()
            .rev()
            .find(|active| active.action != Action::Idle);
        Snapshot {
            active: active.map_or(Phase::Idle, |active| active.phase),
            parent: state
                .active
                .iter()
                .rev()
                .nth(1)
                .map_or(Phase::Idle, |active| active.phase),
            action: account.map_or(Action::Idle, |active| active.action),
            step: account.map_or(Step::Idle, |active| active.step),
            elapsed_ms: active.map_or(0, |active| milliseconds(active.started)),
            samples: state.samples,
            max_us: state.max_us,
            total_us: state.total_us,
            projection_samples: state.projection_samples,
            projection_max_us: state.projection_max_us,
            projection_total_us: state.projection_total_us,
            saturated: state.saturated,
        }
    }

    pub(crate) fn write(snapshot: Option<Snapshot>) {
        use std::io::Write;
        if let Some(snapshot) = snapshot {
            if let Ok(value) = serde_json::to_string(&snapshot) {
                let _ = writeln!(std::io::stderr(), "zabor-native-chat-file-work={value}");
            }
        }
    }
}

impl Span {
    pub(crate) fn step(&self, step: Step) {
        self.step_at(step, Instant::now());
    }

    fn step_at(&self, step: Step, now: Instant) {
        if let Some(token) = self.token {
            let mut state = self
                .trace
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(index) = state
                .active
                .iter()
                .position(|active| active.token == token && active.action != Action::Idle)
            {
                let active = &mut state.active[index];
                if active.step == step {
                    return;
                }
                let previous = (active.step, active.step_started);
                active.step = step;
                active.step_started = now;
                state.finish_projection(previous.0, previous.1, now);
            }
        }
    }

    fn finish_at(&self, now: Instant) {
        let Some(token) = self.token else {
            return;
        };
        let mut state = self
            .trace
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(index) = state.active.iter().position(|active| active.token == token) else {
            return;
        };
        let active = state.active.remove(index);
        state.finish_projection(active.step, active.step_started, now);
        let index = active.phase as usize;
        let elapsed = now
            .saturating_duration_since(active.started)
            .as_micros()
            .min(u128::from(MAX_VALUE)) as u64;
        state.samples[index] = state.samples[index].saturating_add(1).min(MAX_VALUE);
        state.max_us[index] = state.max_us[index].max(elapsed);
        state.total_us[index] = state.total_us[index].saturating_add(elapsed).min(MAX_VALUE);
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        self.finish_at(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_report_only_fixed_native_phases_and_nested_completion_returns_to_original_parent() {
        let trace = Arc::new(FileTrace::default());
        let account = trace.enter(Phase::AccountRead);
        let session = trace.enter(Phase::Session);
        assert_eq!(trace.snapshot().active, Phase::Session);
        assert_eq!(trace.snapshot().parent, Phase::AccountRead);
        drop(session);
        assert_eq!(trace.snapshot().active, Phase::AccountRead);
        drop(account);
        let snapshot = trace.snapshot();
        assert_eq!(snapshot.active, Phase::Idle);
        assert_eq!(snapshot.samples[Phase::AccountRead as usize], 1);
        assert_eq!(snapshot.samples[Phase::Session as usize], 1);
        let value = serde_json::to_value(snapshot).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 12);
        assert_eq!(value["samples"].as_array().unwrap().len(), 10);
        for key in ["projectionSamples", "projectionMaxUs", "projectionTotalUs"] {
            assert_eq!(value[key], serde_json::json!([0, 0, 0]));
        }
    }

    #[test]
    fn account_action_and_step_survive_nested_spans_but_never_restore_a_retired_action() {
        let trace = Arc::new(FileTrace::default());
        let account = trace.enter_account(Action::MarkRead);
        account.step(Step::Native);
        let session = trace.enter(Phase::Session);
        assert_eq!(trace.snapshot().action, Action::MarkRead);
        assert_eq!(trace.snapshot().step, Step::Native);
        drop(session);
        account.step(Step::Projection);
        let projection = trace.enter(Phase::Projection);
        assert_eq!(trace.snapshot().active, Phase::Projection);
        assert_eq!(trace.snapshot().action, Action::MarkRead);
        assert_eq!(trace.snapshot().step, Step::Projection);
        drop(account);
        assert_eq!(trace.snapshot().action, Action::Idle);
        let replacement = trace.enter_account(Action::Open);
        replacement.step(Step::Network);
        drop(projection);
        assert_eq!(trace.snapshot().action, Action::Open);
        assert_eq!(trace.snapshot().step, Step::Network);
        drop(replacement);
        assert_eq!(trace.snapshot().step, Step::Idle);
    }

    #[test]
    fn projection_substeps_accumulate_exact_durations_once_per_transition_or_drop() {
        let trace = Arc::new(FileTrace::default());
        let account = trace.enter_account(Action::Read);
        let start = trace.0.lock().unwrap().active[0].started;
        let at = |micros| start + std::time::Duration::from_micros(micros);
        account.step_at(Step::Connection, at(100));
        account.step_at(Step::Connection, at(120));
        assert_eq!(trace.snapshot().projection_samples, [0; 3]);
        account.step_at(Step::ViewClone, at(140));
        account.step_at(Step::Publication, at(170));
        account.step_at(Step::Reply, at(220));
        account.finish_at(at(250));
        drop(account);
        let snapshot = trace.snapshot();
        assert_eq!(snapshot.projection_samples, [1; 3]);
        assert_eq!(snapshot.projection_max_us, [40, 30, 50]);
        assert_eq!(snapshot.projection_total_us, [40, 30, 50]);
        assert_eq!(snapshot.samples[Phase::AccountRead as usize], 1);
        assert_eq!(snapshot.total_us[Phase::AccountRead as usize], 250);
        let second = trace.enter_account(Action::MarkRead);
        let start = trace.0.lock().unwrap().active[0].started;
        let at = |micros| start + std::time::Duration::from_micros(micros);
        second.step_at(Step::Connection, at(1));
        second.step_at(Step::ViewClone, at(11));
        second.step_at(Step::Publication, at(31));
        second.finish_at(at(71));
        drop(second);
        let snapshot = trace.snapshot();
        assert_eq!(snapshot.projection_samples, [2; 3]);
        assert_eq!(snapshot.projection_max_us, [40, 30, 50]);
        assert_eq!(snapshot.projection_total_us, [50, 50, 90]);
        assert_eq!(snapshot.active, Phase::Idle);
        assert!(!snapshot.saturated);
    }

    #[test]
    fn projection_timing_cannot_be_restored_by_a_retired_parent_child_or_rejected_span() {
        let trace = Arc::new(FileTrace::default());
        let parent = trace.enter_account(Action::Read);
        let start = trace.0.lock().unwrap().active[0].started;
        let at = |micros| start + std::time::Duration::from_micros(micros);
        parent.step_at(Step::Publication, at(10));
        let child = trace.enter(Phase::Projection);
        child.step_at(Step::Connection, at(15));
        parent.finish_at(at(30));
        parent.step_at(Step::ViewClone, at(40));
        drop(parent);
        assert_eq!(trace.snapshot().projection_total_us, [0, 0, 20]);
        assert_eq!(trace.snapshot().step, Step::Idle);
        let replacement = trace.enter_account(Action::Open);
        let start = trace.0.lock().unwrap().active.last().unwrap().started;
        let at = |micros| start + std::time::Duration::from_micros(micros);
        replacement.step_at(Step::Connection, at(5));
        child.finish_at(at(10));
        child.step_at(Step::Publication, at(15));
        drop(child);
        replacement.finish_at(at(25));
        drop(replacement);
        trace.0.lock().unwrap().next = MAX_VALUE;
        let rejected = trace.enter_account(Action::Read);
        rejected.step_at(Step::Publication, at(30));
        drop(rejected);
        let snapshot = trace.snapshot();
        assert_eq!(snapshot.projection_samples, [1, 0, 1]);
        assert_eq!(snapshot.projection_max_us, [20, 0, 20]);
        assert_eq!(snapshot.projection_total_us, [20, 0, 20]);
        assert_eq!(snapshot.active, Phase::Idle);
        assert_eq!(snapshot.step, Step::Idle);
        assert!(snapshot.saturated);
    }

    #[test]
    fn projection_samples_maxima_and_totals_never_exceed_safe_integer_bounds() {
        let trace = Arc::new(FileTrace::default());
        {
            let mut state = trace.0.lock().unwrap();
            state.projection_samples = [MAX_VALUE; 3];
            state.projection_max_us = [MAX_VALUE - 1; 3];
            state.projection_total_us = [MAX_VALUE - 1; 3];
        }
        for step in [Step::Connection, Step::ViewClone, Step::Publication] {
            let account = trace.enter_account(Action::Read);
            let start = trace.0.lock().unwrap().active[0].started;
            account.step_at(step, start);
            account.finish_at(start + std::time::Duration::from_micros(MAX_VALUE + 1));
            drop(account);
        }
        let snapshot = trace.snapshot();
        assert_eq!(snapshot.projection_samples, [MAX_VALUE; 3]);
        assert_eq!(snapshot.projection_max_us, [MAX_VALUE; 3]);
        assert_eq!(snapshot.projection_total_us, [MAX_VALUE; 3]);
        let value = serde_json::to_value(snapshot).unwrap();
        for key in ["projectionSamples", "projectionMaxUs", "projectionTotalUs"] {
            assert_eq!(
                value[key],
                serde_json::json!([MAX_VALUE, MAX_VALUE, MAX_VALUE])
            );
        }
    }

    #[test]
    fn dropping_an_obsolete_parent_never_restores_it_after_the_child_or_replacement_finishes() {
        let trace = Arc::new(FileTrace::default());
        let parent = trace.enter(Phase::Continuation);
        let child = trace.enter(Phase::Receive);
        drop(parent);
        assert_eq!(trace.snapshot().active, Phase::Receive);
        assert_eq!(trace.snapshot().parent, Phase::Idle);
        let replacement = trace.enter(Phase::AccountAction);
        drop(child);
        assert_eq!(trace.snapshot().active, Phase::AccountAction);
        assert_eq!(trace.snapshot().parent, Phase::Idle);
        drop(replacement);
        assert_eq!(trace.snapshot().active, Phase::Idle);
    }

    #[test]
    fn scope_depth_and_counters_are_bounded_without_wrapping_or_discarding_an_active_scope() {
        let trace = Arc::new(FileTrace::default());
        let scopes = (0..MAX_DEPTH)
            .map(|_| trace.enter(Phase::Binary))
            .collect::<Vec<_>>();
        let excess = trace.enter(Phase::Projection);
        assert_eq!(trace.0.lock().unwrap().active.len(), MAX_DEPTH);
        assert!(trace.snapshot().saturated);
        drop(excess);
        assert_eq!(trace.snapshot().active, Phase::Binary);
        drop(scopes);
        trace.0.lock().unwrap().next = MAX_VALUE;
        drop(trace.enter(Phase::Projection));
        assert_eq!(trace.snapshot().active, Phase::Idle);
        assert_eq!(
            trace.snapshot().samples[Phase::Binary as usize],
            MAX_DEPTH as u64
        );
        assert_eq!(trace.snapshot().samples[Phase::Projection as usize], 0);
    }
}
