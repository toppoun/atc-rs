use std::collections::{HashMap, HashSet, VecDeque};

use crate::source_name::SourceName;
use crate::tui::message::{RunId, RunKind, RunRequest, RunScope, RunTarget};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestArrival {
    IgnoredStale,
    Accepted { cancel_active: bool },
}

/// How an arriving request treats the work of other problems. Decided once per arrival, so
/// what is displayed as cancelled is what the scheduler cancels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArrivalOrder {
    /// The latest request goes first and preempts everything else.
    Preempt,
    /// A normal test whose source is held, or was held when the test was asked for. It
    /// cannot start before the hold ends, or arrives late because of it.
    AfterHold,
}

impl ArrivalOrder {
    /// Whether `other`, active or in the foreground, goes on when `request` arrives.
    fn keeps(self, request: &RunRequest, other: &RunRequest) -> bool {
        self == Self::AfterHold
            && other.target != request.target
            && (other.kind.preserve_on_preemption() || other.issued_at >= request.issued_at)
    }

    /// Whether `other` is a Stress or User Input that `request` waits behind.
    fn yields(self, request: &RunRequest, other: &RunRequest) -> bool {
        !other.kind.preserve_on_preemption() && self.keeps(request, other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartState {
    Ready,
    Held,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StressCancellation {
    Ignored,
    Accepted { cancel_active: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveLogicalState {
    Latest,
    Obsolete,
    Cancelled,
}

#[derive(Debug)]
struct ActiveRequest {
    request: RunRequest,
    logical_state: ActiveLogicalState,
    cancel_requested: bool,
}

#[derive(Debug)]
pub(super) struct RetiredActive {
    request: RunRequest,
    is_latest: bool,
    requeue_eligible: bool,
}

impl RetiredActive {
    pub(super) fn request(&self) -> RunRequest {
        self.request.clone()
    }

    pub(super) fn is_latest(&self) -> bool {
        self.is_latest
    }
}

#[derive(Debug, Default)]
pub(super) struct RunScheduler {
    active: Option<ActiveRequest>,
    foreground: Option<RunRequest>,
    pending: VecDeque<RunRequest>,
    latest_seen: HashMap<RunTarget, RunId>,
    retired_user_input_revisions: HashMap<RunTarget, u64>,
}

impl RunScheduler {
    pub(super) fn active_request(&self) -> Option<RunRequest> {
        self.active.as_ref().map(|active| active.request.clone())
    }

    pub(super) fn foreground_request(&self) -> Option<&RunRequest> {
        self.foreground.as_ref()
    }

    /// The worker has already joined and retired any active attempt in this scope.
    pub(super) fn discard_scope(&mut self, scope: &RunScope) -> Vec<RunRequest> {
        self.discard_matching(|target| &target.scope == scope)
    }

    pub(super) fn discard_scopes(&mut self, scopes: &HashSet<RunScope>) {
        self.discard_matching(|target| scopes.contains(&target.scope));
    }

    fn discard_matching(&mut self, matches: impl Fn(&RunTarget) -> bool) -> Vec<RunRequest> {
        debug_assert!(
            self.active
                .as_ref()
                .is_none_or(|active| !matches(&active.request.target))
        );
        let mut discarded = Vec::new();
        if self
            .foreground
            .as_ref()
            .is_some_and(|request| matches(&request.target))
        {
            discarded.extend(self.foreground.take());
        }
        self.pending.retain(|request| {
            if matches(&request.target) {
                discarded.push(request.clone());
                false
            } else {
                true
            }
        });
        self.latest_seen.retain(|target, _| !matches(target));
        self.retired_user_input_revisions
            .retain(|target, _| !matches(target));
        debug_assert!(self.invariants_hold());
        discarded
    }

    pub(super) fn arrival_order(request: &RunRequest) -> ArrivalOrder {
        if request.concerns_hold() {
            ArrivalOrder::AfterHold
        } else {
            ArrivalOrder::Preempt
        }
    }

    /// The Stress and User Input runs that `request_arrived_in` ends if it accepts `request`.
    /// They are never queued again, unlike a preempted Samples run.
    pub(super) fn displaced_by(
        &self,
        request: &RunRequest,
        order: ArrivalOrder,
    ) -> Vec<RunRequest> {
        self.foreground
            .iter()
            .chain(self.active.as_ref().map(|active| &active.request))
            .filter(|other| !other.kind.preserve_on_preemption() && !order.keeps(request, other))
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(super) fn request_arrived(&mut self, request: RunRequest) -> RequestArrival {
        let order = Self::arrival_order(&request);
        self.request_arrived_in(request, order)
    }

    pub(super) fn request_arrived_in(
        &mut self,
        request: RunRequest,
        order: ArrivalOrder,
    ) -> RequestArrival {
        if self.request_retired(&request)
            || matches!(&request.kind, RunKind::UserInput(snapshot)
                if !snapshot.start_gate.is_current(snapshot.source_revision, &request.source))
            || self
                .latest_seen
                .get(&request.target)
                .is_some_and(|latest| request.run_id <= *latest)
        {
            return RequestArrival::IgnoredStale;
        }

        self.latest_seen
            .insert(request.target.clone(), request.run_id);
        self.remove_pending_problem(&request.target);

        let waits_behind = self
            .foreground
            .iter()
            .chain(
                self.active
                    .as_ref()
                    .filter(|active| !active.cancel_requested)
                    .map(|active| &active.request),
            )
            .any(|other| order.yields(&request, other));
        if waits_behind {
            // The foreground keeps its place, unless this request replaces or ends it.
            if self.foreground.as_ref().is_some_and(|foreground| {
                foreground.target == request.target || !order.keeps(&request, foreground)
            }) {
                self.foreground = None;
            }
        } else if let Some(previous_foreground) = self.foreground.take()
            && previous_foreground.target != request.target
            && previous_foreground.kind.preserve_on_preemption()
        {
            self.push_pending_latest(previous_foreground);
        }

        let cancel_active = if let Some(active) = self.active.as_mut() {
            if active.request.target == request.target {
                active.logical_state = ActiveLogicalState::Obsolete;
            }

            if active.cancel_requested || order.keeps(&request, &active.request) {
                false
            } else {
                active.cancel_requested = true;
                true
            }
        } else {
            false
        };

        if waits_behind {
            self.pending.push_back(request);
        } else {
            self.foreground = Some(request);
        }
        debug_assert!(self.invariants_hold());

        RequestArrival::Accepted { cancel_active }
    }

    pub(super) fn retire_user_input_runs(
        &mut self,
        target: &RunTarget,
        before_source_revision: u64,
    ) {
        let minimum = self
            .retired_user_input_revisions
            .entry(target.clone())
            .or_default();
        *minimum = (*minimum).max(before_source_revision);
        let matches_retired = |request: &RunRequest| {
            request.target == *target
                && matches!(&request.kind, RunKind::UserInput(snapshot)
                    if snapshot.source_revision < *minimum)
        };
        if self.foreground.as_ref().is_some_and(matches_retired) {
            self.foreground = None;
        }
        self.pending.retain(|request| !matches_retired(request));
        // Active attempts retain their existing join/retire lifecycle. They never requeue,
        // and the UI already invalidated their result identity at source removal.
        debug_assert!(self.invariants_hold());
    }

    fn request_retired(&self, request: &RunRequest) -> bool {
        request.source_lifetime.is_retired()
            || request.hold_abandoned()
            || matches!(&request.kind, RunKind::UserInput(snapshot)
            if snapshot.start_gate.is_retired(snapshot.source_revision)
                || self.retired_user_input_revisions.get(&request.target)
                    .is_some_and(|minimum| snapshot.source_revision < *minimum))
    }

    fn start_state(&self, request: &RunRequest) -> StartState {
        // The hold first: once it is seen ended, a mark left by its end is seen as well.
        let held = request.is_held();
        if self.request_retired(request) {
            StartState::Retired
        } else if held {
            StartState::Held
        } else {
            StartState::Ready
        }
    }

    /// Takes out the waiting requests of holds that ended without a release.
    pub(super) fn take_abandoned(&mut self) -> Vec<RunRequest> {
        let mut abandoned: Vec<_> = self
            .foreground
            .take_if(|request| request.hold_abandoned())
            .into_iter()
            .collect();
        self.pending.retain(|request| {
            let discard = request.hold_abandoned();
            if discard {
                abandoned.push(request.clone());
            }
            !discard
        });
        debug_assert!(self.invariants_hold());
        abandoned
    }

    pub(super) fn discard_removed_source(&mut self, target: &RunTarget, source: &SourceName) {
        let removed = |request: &RunRequest| {
            request.target == *target
                && request.source == *source
                && request.source_lifetime.is_retired()
        };
        if self.foreground.as_ref().is_some_and(removed) {
            self.foreground = None;
        }
        self.pending.retain(|request| !removed(request));
        debug_assert!(self.invariants_hold());
    }

    pub(super) fn cancel_stress(
        &mut self,
        target: &RunTarget,
        run_id: RunId,
    ) -> StressCancellation {
        let matches_stress = |request: &RunRequest| {
            request.matches(target, run_id) && matches!(request.kind, RunKind::Stress { .. })
        };

        if self.foreground.as_ref().is_some_and(matches_stress) {
            self.foreground = None;
            debug_assert!(self.invariants_hold());
            return StressCancellation::Accepted {
                cancel_active: false,
            };
        }

        if let Some(position) = self.pending.iter().position(matches_stress) {
            self.pending.remove(position);
            debug_assert!(self.invariants_hold());
            return StressCancellation::Accepted {
                cancel_active: false,
            };
        }

        let Some(active) = self
            .active
            .as_mut()
            .filter(|active| matches_stress(&active.request))
        else {
            debug_assert!(self.invariants_hold());
            return StressCancellation::Ignored;
        };

        active.logical_state = ActiveLogicalState::Cancelled;
        let cancel_active = !std::mem::replace(&mut active.cancel_requested, true);
        debug_assert!(self.invariants_hold());

        StressCancellation::Accepted { cancel_active }
    }

    #[cfg(test)]
    pub(super) fn start_next(&mut self) -> Option<RunRequest> {
        self.start_next_with_retirement(|_| {})
    }

    pub(super) fn start_next_with_retirement(
        &mut self,
        mut retired: impl FnMut(&RunRequest),
    ) -> Option<RunRequest> {
        if self.active.is_some() {
            return None;
        }

        let request = self.take_startable(&mut retired)?;

        debug_assert_eq!(self.latest_seen.get(&request.target), Some(&request.run_id));

        self.active = Some(ActiveRequest {
            request: request.clone(),
            logical_state: ActiveLogicalState::Latest,
            cancel_requested: false,
        });
        debug_assert!(self.invariants_hold());

        Some(request)
    }

    /// The foreground, then the queue in its order. Held requests keep their places.
    fn take_startable(&mut self, retired: &mut impl FnMut(&RunRequest)) -> Option<RunRequest> {
        if let Some(request) = self.foreground.take() {
            match self.start_state(&request) {
                StartState::Ready => return Some(request),
                StartState::Held => self.foreground = Some(request),
                StartState::Retired => retired(&request),
            }
        }
        let mut position = 0;
        while let Some(request) = self.pending.get(position) {
            match self.start_state(request) {
                StartState::Ready => return self.pending.remove(position),
                StartState::Held => position += 1,
                StartState::Retired => {
                    retired(request);
                    self.pending.remove(position);
                }
            }
        }
        None
    }

    pub(super) fn retire_active(&mut self) -> Option<RetiredActive> {
        let active = self.active.take()?;
        let is_latest = active.logical_state == ActiveLogicalState::Latest
            && self.latest_seen.get(&active.request.target) == Some(&active.request.run_id)
            && !self.has_logical_request_for(&active.request.target);
        let requeue_eligible = is_latest && active.request.kind.preserve_on_preemption();

        debug_assert!(self.invariants_hold());

        Some(RetiredActive {
            request: active.request,
            is_latest,
            requeue_eligible,
        })
    }

    pub(super) fn requeue_retired(&mut self, retired: RetiredActive) -> bool {
        let request = retired.request;

        if !retired.requeue_eligible
            || self.request_retired(&request)
            || self.latest_seen.get(&request.target) != Some(&request.run_id)
            || self.has_logical_request_for(&request.target)
        {
            debug_assert!(self.invariants_hold());
            return false;
        }

        self.pending.push_back(request);
        debug_assert!(self.invariants_hold());
        true
    }

    fn remove_pending_problem(&mut self, target: &RunTarget) -> Option<RunRequest> {
        let position = self
            .pending
            .iter()
            .position(|request| request.target == *target)?;
        self.pending.remove(position)
    }

    fn push_pending_latest(&mut self, request: RunRequest) {
        self.remove_pending_problem(&request.target);
        self.pending.push_back(request);
    }

    fn has_logical_request_for(&self, target: &RunTarget) -> bool {
        self.foreground
            .as_ref()
            .is_some_and(|request| request.target == *target)
            || self.pending.iter().any(|request| request.target == *target)
    }

    fn invariants_hold(&self) -> bool {
        let mut logical_problems = HashSet::new();

        if let Some(foreground) = &self.foreground
            && (!logical_problems.insert(&foreground.target)
                || self.latest_seen.get(&foreground.target) != Some(&foreground.run_id))
        {
            return false;
        }

        for pending in &self.pending {
            if !logical_problems.insert(&pending.target)
                || self.latest_seen.get(&pending.target) != Some(&pending.run_id)
            {
                return false;
            }
        }

        if let Some(active) = &self.active {
            match active.logical_state {
                ActiveLogicalState::Latest => {
                    if !logical_problems.insert(&active.request.target)
                        || self.latest_seen.get(&active.request.target)
                            != Some(&active.request.run_id)
                    {
                        return false;
                    }
                }
                ActiveLogicalState::Obsolete => {
                    // The newer same-problem request may already have been explicitly
                    // cancelled, so latest_seen remains authoritative even when no queued
                    // replacement remains.
                    if self
                        .latest_seen
                        .get(&active.request.target)
                        .is_none_or(|latest| *latest <= active.request.run_id)
                    {
                        return false;
                    }
                }
                ActiveLogicalState::Cancelled => {
                    if !matches!(active.request.kind, RunKind::Stress { .. })
                        || self
                            .latest_seen
                            .get(&active.request.target)
                            .is_none_or(|latest| *latest < active.request.run_id)
                    {
                        return false;
                    }
                }
            }
        }

        true
    }
}

#[cfg(test)]
mod tests {
    mod run_hold;

    use super::*;
    use crate::language::Language;
    use crate::tui::message::RunKind;

    fn request(problem: usize, run_id: RunId) -> RunRequest {
        RunRequest {
            source_lifetime: Default::default(),
            issued_at: std::time::Instant::now(),
            hold: None,
            run_id,
            target: RunTarget::fixture(problem),
            source: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
            debug: false,
            kind: RunKind::Samples,
        }
    }

    fn ids(requests: impl IntoIterator<Item = RunRequest>) -> Vec<(usize, RunId)> {
        requests
            .into_iter()
            .map(|request| (request.target.fixture_index(), request.run_id))
            .collect()
    }

    fn pending_ids(scheduler: &RunScheduler) -> Vec<(usize, RunId)> {
        ids(scheduler.pending.iter().cloned())
    }

    fn foreground_id(scheduler: &RunScheduler) -> Option<(usize, RunId)> {
        scheduler
            .foreground
            .as_ref()
            .map(|request| (request.target.fixture_index(), request.run_id))
    }

    fn assert_invariants(scheduler: &RunScheduler) {
        assert!(scheduler.invariants_hold());

        let pending_problems = scheduler
            .pending
            .iter()
            .map(|request| request.target.fixture_index())
            .collect::<HashSet<_>>();
        assert_eq!(pending_problems.len(), scheduler.pending.len());

        if let Some(foreground) = &scheduler.foreground {
            assert!(!pending_problems.contains(&foreground.target.fixture_index()));
        }
    }

    fn start(scheduler: &mut RunScheduler, request: RunRequest) {
        assert_eq!(
            scheduler.request_arrived(request.clone()),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );
        assert_eq!(scheduler.start_next(), Some(request));
    }

    #[test]
    fn empty_scheduler_accepts_a_foreground_request() {
        let mut scheduler = RunScheduler::default();
        let a1 = request(0, 1);

        assert_eq!(
            scheduler.request_arrived(a1),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );
        assert_eq!(foreground_id(&scheduler), Some((0, 1)));
        assert!(scheduler.pending.is_empty());
        assert_invariants(&scheduler);
    }

    #[test]
    fn discarding_scope_removes_its_foreground_pending_and_history_only() {
        let mut scheduler = RunScheduler::default();
        let old_pending = request(0, 1);
        let old_foreground = request(1, 2);
        let other_scope = RunScope::new("abc480");
        let other = RunRequest {
            target: other_scope.target(&old_pending.target.task_id),
            ..old_pending.clone()
        };
        for request in [&old_pending, &other, &old_foreground] {
            scheduler.request_arrived(request.clone());
        }
        scheduler.retire_user_input_runs(&old_pending.target, 7);
        scheduler.retire_user_input_runs(&other.target, 5);

        assert_eq!(
            scheduler.discard_scope(&old_pending.target.scope),
            [old_foreground, old_pending]
        );
        assert_eq!(
            scheduler.latest_seen,
            HashMap::from([(other.target.clone(), 1)])
        );
        assert_eq!(
            scheduler.retired_user_input_revisions,
            HashMap::from([(other.target.clone(), 5)])
        );
        assert_eq!(scheduler.start_next(), Some(other));
    }

    #[test]
    fn same_foreground_problem_is_replaced_without_becoming_pending() {
        let mut scheduler = RunScheduler::default();
        scheduler.request_arrived(request(0, 1));

        assert_eq!(
            scheduler.request_arrived(request(0, 2)),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );
        assert_eq!(foreground_id(&scheduler), Some((0, 2)));
        assert!(scheduler.pending.is_empty());
        assert_invariants(&scheduler);
    }

    #[test]
    fn different_foreground_problem_demotes_the_previous_one_to_the_tail() {
        let mut scheduler = RunScheduler::default();
        scheduler.request_arrived(request(1, 1));
        scheduler.request_arrived(request(2, 2));

        assert_eq!(foreground_id(&scheduler), Some((2, 2)));
        assert_eq!(pending_ids(&scheduler), [(1, 1)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn pending_first_problem_is_replaced_and_promoted_without_reordering_others() {
        let mut scheduler = scheduler_with_three_pending();

        assert_eq!(
            scheduler.request_arrived(request(0, 10)),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(foreground_id(&scheduler), Some((0, 10)));
        assert_eq!(pending_ids(&scheduler), [(1, 3), (2, 4)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn pending_middle_problem_is_replaced_and_promoted_without_reordering_others() {
        let mut scheduler = scheduler_with_three_pending();

        assert_eq!(
            scheduler.request_arrived(request(1, 10)),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(foreground_id(&scheduler), Some((1, 10)));
        assert_eq!(pending_ids(&scheduler), [(0, 2), (2, 4)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn stale_request_does_not_replace_foreground_or_request_cancellation() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(9, 1));
        scheduler.request_arrived(request(0, 3));

        assert_eq!(
            scheduler.request_arrived(request(0, 2)),
            RequestArrival::IgnoredStale
        );
        assert_eq!(foreground_id(&scheduler), Some((0, 3)));
        assert!(scheduler.pending.is_empty());
        assert_invariants(&scheduler);
    }

    #[test]
    fn stale_request_does_not_replace_pending_latest() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(9, 1));
        scheduler.request_arrived(request(0, 3));
        scheduler.request_arrived(request(1, 4));
        assert_eq!(pending_ids(&scheduler), [(0, 3)]);

        assert_eq!(
            scheduler.request_arrived(request(0, 2)),
            RequestArrival::IgnoredStale
        );
        assert_eq!(foreground_id(&scheduler), Some((1, 4)));
        assert_eq!(pending_ids(&scheduler), [(0, 3)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn same_problem_request_makes_the_active_attempt_obsolete_and_not_requeueable() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));

        assert_eq!(
            scheduler.request_arrived(request(0, 2)),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(
            scheduler.active.as_ref().unwrap().logical_state,
            ActiveLogicalState::Obsolete
        );

        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.requeue_eligible);
        assert!(!scheduler.requeue_retired(retired));
        assert_eq!(foreground_id(&scheduler), Some((0, 2)));
        assert_invariants(&scheduler);
    }

    #[test]
    fn different_problem_request_keeps_the_active_attempt_requeue_eligible() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));

        assert_eq!(
            scheduler.request_arrived(request(1, 2)),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(
            scheduler.active.as_ref().unwrap().logical_state,
            ActiveLogicalState::Latest
        );

        let retired = scheduler.retire_active().unwrap();
        assert!(retired.requeue_eligible);
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(foreground_id(&scheduler), Some((1, 2)));
        assert_eq!(pending_ids(&scheduler), [(0, 1)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn a_requeued_request_keeps_its_own_source() {
        use crate::source_name::SourceName;
        let mut scheduler = RunScheduler::default();
        let named = RunRequest {
            source: SourceName::fixture(&["A", "B"], "A.retry.cpp"),
            ..request(0, 1)
        };
        start(&mut scheduler, named.clone());
        scheduler.request_arrived(request(1, 2));
        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(pending_ids(&scheduler), [(0, 1)]);
        // Requeue never re-targets the request to the primary or another selected source.
        assert_eq!(scheduler.start_next(), Some(request(1, 2)));
        scheduler.retire_active();
        assert_eq!(scheduler.start_next(), Some(named));
        assert_invariants(&scheduler);
    }

    #[test]
    fn removal_retires_waiting_and_requeued_samples_by_source_lifetime() {
        use crate::tui::message::RunGeneration;
        let generation = RunGeneration::new("abc123");
        let source = SourceName::primary_fixture("A", Language::Python);
        let old = generation.request("task", source.clone(), false, RunKind::Samples);
        let other = generation.request("other", source.clone(), false, RunKind::Samples);

        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, old.clone());
        scheduler.request_arrived(other.clone());
        let retired = scheduler.retire_active().unwrap();
        generation.retire_source(&old.target, &source);
        assert!(!scheduler.requeue_retired(retired));
        assert_eq!(
            scheduler.request_arrived(old.clone()),
            RequestArrival::IgnoredStale
        );
        assert_eq!(scheduler.start_next(), Some(other));
        scheduler.retire_active().unwrap();

        let waiting = generation.request("task", source.clone(), false, RunKind::Samples);
        scheduler.request_arrived(waiting.clone());
        generation.retire_source(&waiting.target, &source);
        assert_eq!(scheduler.start_next(), None);

        let recreated = generation.request("task", source.clone(), false, RunKind::Samples);
        scheduler.request_arrived(recreated.clone());
        scheduler.discard_removed_source(&old.target, &source);
        assert_eq!(scheduler.start_next(), Some(recreated));
        assert_invariants(&scheduler);
    }

    #[test]
    fn active_becomes_obsolete_when_same_problem_arrives_during_preemption() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));
        scheduler.request_arrived(request(1, 2));

        assert_eq!(
            scheduler.request_arrived(request(0, 3)),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );
        assert_eq!(foreground_id(&scheduler), Some((0, 3)));
        assert_eq!(pending_ids(&scheduler), [(1, 2)]);

        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.requeue_eligible);
        assert!(!scheduler.requeue_retired(retired));
        assert_invariants(&scheduler);
    }

    #[test]
    fn rapid_foreground_changes_preserve_each_displaced_latest_in_fifo_order() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));

        assert_eq!(
            scheduler.request_arrived(request(1, 2)),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(
            scheduler.request_arrived(request(2, 3)),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );
        assert_eq!(
            scheduler.request_arrived(request(3, 4)),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );

        assert_eq!(foreground_id(&scheduler), Some((3, 4)));
        assert_eq!(pending_ids(&scheduler), [(1, 2), (2, 3)]);
        assert_eq!(
            scheduler.active.as_ref().unwrap().logical_state,
            ActiveLogicalState::Latest
        );
        assert_invariants(&scheduler);
    }

    #[test]
    fn long_sequence_keeps_only_each_problems_latest_request() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));

        for request in [
            request(1, 2),
            request(0, 3),
            request(2, 4),
            request(1, 5),
            request(0, 6),
            request(2, 7),
        ] {
            scheduler.request_arrived(request.clone());
            assert_invariants(&scheduler);
        }

        assert_eq!(foreground_id(&scheduler), Some((2, 7)));
        assert_eq!(pending_ids(&scheduler), [(1, 5), (0, 6)]);
        assert_eq!(
            scheduler.active.as_ref().unwrap().logical_state,
            ActiveLogicalState::Obsolete
        );
    }

    #[test]
    fn quiescence_runs_foreground_then_pending_fifo() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));
        scheduler.request_arrived(request(1, 2));
        scheduler.request_arrived(request(2, 3));
        scheduler.request_arrived(request(3, 4));

        // active Aは自然完了したものとしてdropし、requeueしない。
        assert!(scheduler.retire_active().is_some());

        let mut order = Vec::new();
        while let Some(next) = scheduler.start_next() {
            order.push((next.target.fixture_index(), next.run_id));
            assert!(scheduler.retire_active().is_some());
        }

        assert_eq!(order, [(3, 4), (1, 2), (2, 3)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn cancelled_active_returns_after_older_pending_requests() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));
        scheduler.request_arrived(request(1, 2));
        scheduler.request_arrived(request(2, 3));
        scheduler.request_arrived(request(3, 4));

        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(foreground_id(&scheduler), Some((3, 4)));
        assert_eq!(pending_ids(&scheduler), [(1, 2), (2, 3), (0, 1)]);

        let mut order = Vec::new();
        while let Some(next) = scheduler.start_next() {
            order.push((next.target.fixture_index(), next.run_id));
            assert!(scheduler.retire_active().is_some());
        }
        assert_eq!(order, [(3, 4), (1, 2), (2, 3), (0, 1)]);
        assert_invariants(&scheduler);
    }

    #[test]
    fn stale_request_cannot_resurrect_after_latest_request_finishes() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 3));
        assert!(scheduler.retire_active().is_some());

        assert_eq!(
            scheduler.request_arrived(request(0, 2)),
            RequestArrival::IgnoredStale
        );
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    #[test]
    fn duplicate_run_id_is_ignored_without_replacing_the_payload() {
        let mut scheduler = RunScheduler::default();
        let original = request(0, 3);
        scheduler.request_arrived(original.clone());

        let duplicate = RunRequest {
            source_lifetime: Default::default(),
            issued_at: std::time::Instant::now(),
            hold: None,
            run_id: 3,
            target: RunTarget::fixture(0),
            source: crate::source_name::SourceName::primary_fixture("A", Language::Python),
            debug: true,
            kind: RunKind::Samples,
        };
        assert_eq!(
            scheduler.request_arrived(duplicate),
            RequestArrival::IgnoredStale
        );
        assert_eq!(scheduler.start_next(), Some(original));
        assert_invariants(&scheduler);
    }

    #[test]
    fn stress_foreground_is_discarded_instead_of_demoted_to_pending() {
        let mut scheduler = RunScheduler::default();
        let stress = RunRequest {
            kind: RunKind::Stress {
                base_seed: 42,
                count: None,
            },
            ..request(0, 1)
        };
        let b = request(1, 2);

        assert_eq!(
            scheduler.request_arrived(stress.clone()),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );
        assert_eq!(
            scheduler.request_arrived(b.clone()),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );

        assert_eq!(scheduler.start_next(), Some(b));
        assert!(scheduler.pending.is_empty());
        assert_invariants(&scheduler);
    }

    #[test]
    fn cancelled_stress_request_is_never_requeued() {
        let mut scheduler = RunScheduler::default();
        let stress = RunRequest {
            kind: RunKind::Stress {
                base_seed: 42,
                count: None,
            },
            ..request(0, 1)
        };

        start(&mut scheduler, stress);
        let retired = scheduler.retire_active().unwrap();

        assert!(retired.is_latest());
        assert!(!retired.requeue_eligible);
        assert!(!scheduler.requeue_retired(retired));
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    #[test]
    fn queued_stress_cancellation_removes_exact_generation_before_it_can_start() {
        let mut scheduler = RunScheduler::default();
        let sample = request(0, 1);
        let stress = RunRequest {
            kind: RunKind::Stress {
                base_seed: 42,
                count: None,
            },
            ..request(1, 2)
        };
        start(&mut scheduler, sample.clone());
        assert_eq!(
            scheduler.request_arrived(stress.clone()),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );

        assert_eq!(
            scheduler.cancel_stress(&stress.target, stress.run_id),
            StressCancellation::Accepted {
                cancel_active: false
            }
        );
        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(scheduler.start_next(), Some(sample));
        assert!(scheduler.retire_active().is_some());
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    #[test]
    fn cancelling_same_problem_queued_stress_does_not_resurrect_obsolete_attempt() {
        let mut scheduler = RunScheduler::default();
        let sample = request(0, 1);
        let stress = RunRequest {
            kind: RunKind::Stress {
                base_seed: 42,
                count: None,
            },
            ..request(0, 2)
        };
        start(&mut scheduler, sample.clone());
        assert_eq!(
            scheduler.request_arrived(stress.clone()),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );

        assert_eq!(
            scheduler.cancel_stress(&stress.target, stress.run_id),
            StressCancellation::Accepted {
                cancel_active: false
            }
        );
        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.is_latest());
        assert!(!scheduler.requeue_retired(retired));
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    #[test]
    fn active_stress_cancellation_is_identity_scoped_and_terminal() {
        let mut scheduler = RunScheduler::default();
        let stress = RunRequest {
            kind: RunKind::Stress {
                base_seed: 42,
                count: None,
            },
            ..request(0, 10)
        };
        start(&mut scheduler, stress);

        assert_eq!(
            scheduler.cancel_stress(&RunTarget::fixture(0), 9),
            StressCancellation::Ignored
        );
        assert_eq!(
            scheduler.cancel_stress(&RunTarget::fixture(1), 10),
            StressCancellation::Ignored
        );
        assert_eq!(
            scheduler.cancel_stress(&RunTarget::fixture(0), 10),
            StressCancellation::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(
            scheduler.cancel_stress(&RunTarget::fixture(0), 10),
            StressCancellation::Accepted {
                cancel_active: false
            }
        );

        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.is_latest());
        assert!(!scheduler.requeue_retired(retired));
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    #[test]
    fn stale_stress_cancellation_cannot_remove_a_newer_generation() {
        let mut scheduler = RunScheduler::default();
        let old = RunRequest {
            kind: RunKind::Stress {
                base_seed: 10,
                count: None,
            },
            ..request(0, 10)
        };
        let new = RunRequest {
            kind: RunKind::Stress {
                base_seed: 11,
                count: None,
            },
            ..request(0, 11)
        };
        scheduler.request_arrived(old.clone());
        scheduler.request_arrived(new.clone());

        assert_eq!(
            scheduler.cancel_stress(&old.target, old.run_id),
            StressCancellation::Ignored
        );
        assert_eq!(scheduler.start_next(), Some(new));
        assert_invariants(&scheduler);
    }

    #[test]
    fn cancelling_old_active_stress_before_new_arrival_preserves_new_generation() {
        let mut scheduler = RunScheduler::default();
        let old = RunRequest {
            kind: RunKind::Stress {
                base_seed: 10,
                count: None,
            },
            ..request(0, 10)
        };
        let new = RunRequest {
            kind: RunKind::Stress {
                base_seed: 11,
                count: None,
            },
            ..request(0, 11)
        };
        start(&mut scheduler, old.clone());

        assert_eq!(
            scheduler.cancel_stress(&old.target, old.run_id),
            StressCancellation::Accepted {
                cancel_active: true
            }
        );
        assert_eq!(
            scheduler.request_arrived(new.clone()),
            RequestArrival::Accepted {
                cancel_active: false
            }
        );

        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.is_latest());
        assert!(!scheduler.requeue_retired(retired));
        assert_eq!(scheduler.start_next(), Some(new));
        assert_invariants(&scheduler);
    }

    #[test]
    fn newer_active_replacement_then_old_stop_preserves_new_generation() {
        let mut scheduler = RunScheduler::default();
        let old = RunRequest {
            kind: RunKind::Stress {
                base_seed: 10,
                count: None,
            },
            ..request(0, 10)
        };
        let new = RunRequest {
            kind: RunKind::Stress {
                base_seed: 11,
                count: None,
            },
            ..request(0, 11)
        };
        start(&mut scheduler, old.clone());
        assert_eq!(
            scheduler.request_arrived(new.clone()),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );

        assert_eq!(
            scheduler.cancel_stress(&old.target, old.run_id),
            StressCancellation::Accepted {
                cancel_active: false
            }
        );
        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.is_latest());
        assert!(!scheduler.requeue_retired(retired));
        assert_eq!(scheduler.start_next(), Some(new));
        assert_invariants(&scheduler);
    }

    #[test]
    fn accepted_request_preserves_opaque_payload_fields() {
        let mut scheduler = RunScheduler::default();
        let python_debug = RunRequest {
            source_lifetime: Default::default(),
            issued_at: std::time::Instant::now(),
            hold: None,
            run_id: 1,
            target: RunTarget::fixture(0),
            source: crate::source_name::SourceName::primary_fixture("A", Language::Python),
            debug: true,
            kind: RunKind::Samples,
        };

        scheduler.request_arrived(python_debug.clone());

        assert_eq!(scheduler.start_next(), Some(python_debug));
        assert_invariants(&scheduler);
    }

    fn user_input_request(problem: usize, run_id: RunId) -> RunRequest {
        use crate::tui::message::{
            UserInputRunSnapshot, UserInputRunStartGate, UserInputRunTarget,
        };
        let request = request(problem, run_id);
        RunRequest {
            kind: RunKind::UserInput(std::sync::Arc::new(UserInputRunSnapshot {
                problem_index: "A".to_string(),
                target: UserInputRunTarget::Persisted(7),
                input: std::sync::Arc::from("exact\r\n\t界\n"),
                source_revision: 3,
                start_gate: UserInputRunStartGate::fixture(3, &request.source),
            })),
            ..request
        }
    }

    #[test]
    fn equal_task_and_run_ids_in_different_contests_keep_distinct_requests() {
        use crate::tui::message::RunScope;

        let mut scheduler = RunScheduler::default();
        let first = request(0, 7);
        let second = RunRequest {
            target: RunScope::new("abc456").target(&first.target.task_id),
            ..first.clone()
        };
        start(&mut scheduler, first.clone());
        assert_eq!(
            scheduler.request_arrived(second.clone()),
            RequestArrival::Accepted {
                cancel_active: true
            }
        );
        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(scheduler.start_next(), Some(second));
        let finished = scheduler.retire_active().unwrap();
        assert!(finished.is_latest());
        assert_eq!(scheduler.start_next(), Some(first));
    }

    #[test]
    fn source_retirement_compares_revisions_only_within_the_target_and_generation() {
        use crate::tui::message::RunScope;

        let old = user_input_request(0, 1);
        let current = RunRequest {
            target: RunScope::new(old.target.scope.contest_id()).target(&old.target.task_id),
            ..user_input_request(0, 1)
        };
        let other_problem = user_input_request(1, 1);
        let mut scheduler = RunScheduler::default();
        scheduler.retire_user_input_runs(&old.target, 99);
        assert_eq!(scheduler.request_arrived(old), RequestArrival::IgnoredStale);

        for unaffected in [current, other_problem] {
            assert_eq!(
                scheduler.request_arrived(unaffected.clone()),
                RequestArrival::Accepted {
                    cancel_active: false
                }
            );
            assert_eq!(scheduler.start_next(), Some(unaffected));
            let finished = scheduler.retire_active().unwrap();
            assert!(finished.is_latest());
        }
    }

    #[test]
    fn user_input_payload_survives_owned_scheduler_handoff() {
        let mut scheduler = RunScheduler::default();
        let original = user_input_request(0, 1);
        scheduler.request_arrived(original.clone());
        let started = scheduler.start_next().unwrap();
        assert_eq!(started, original);
        let RunKind::UserInput(snapshot) = started.kind else {
            panic!()
        };
        assert_eq!(&*snapshot.input, "exact\r\n\t界\n");
        assert_eq!(snapshot.source_revision, 3);
    }

    #[test]
    fn user_input_active_and_queued_requests_are_never_preserved_on_preemption() {
        for active in [true, false] {
            let mut scheduler = RunScheduler::default();
            let input = user_input_request(0, 1);
            scheduler.request_arrived(input);
            if active {
                scheduler.start_next().unwrap();
            }
            scheduler.request_arrived(request(1, 2));
            if active {
                let retired = scheduler.retire_active().unwrap();
                assert!(!scheduler.requeue_retired(retired));
            }
            assert_eq!(scheduler.start_next(), Some(request(1, 2)));
            scheduler.retire_active().unwrap();
            assert!(scheduler.start_next().is_none());
            assert_invariants(&scheduler);
        }
    }

    #[test]
    fn user_input_preemption_keeps_other_problem_sample_requeue_policy() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(1, 1));
        scheduler.request_arrived(user_input_request(0, 2));
        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(scheduler.start_next(), Some(user_input_request(0, 2)));
        scheduler.retire_active().unwrap();
        assert_eq!(scheduler.start_next(), Some(request(1, 1)));
        assert_invariants(&scheduler);
    }

    #[test]
    fn user_input_removal_retires_waiting_request_without_resurrecting_same_problem_sample() {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(0, 1));
        scheduler.request_arrived(user_input_request(0, 2));
        scheduler.retire_user_input_runs(&RunTarget::fixture(0), 4);
        let retired = scheduler.retire_active().unwrap();
        assert!(!retired.is_latest());
        assert!(!scheduler.requeue_retired(retired));
        assert!(scheduler.start_next().is_none());
        assert_eq!(
            scheduler.request_arrived(user_input_request(0, 2)),
            RequestArrival::IgnoredStale
        );
        assert_eq!(
            scheduler.request_arrived(user_input_request(0, 3)),
            RequestArrival::IgnoredStale
        );
        assert_invariants(&scheduler);
    }

    #[test]
    fn user_input_removal_boundary_is_monotonic_and_preserves_recreated_generation() {
        let mut scheduler = RunScheduler::default();
        scheduler.request_arrived(user_input_request(0, 1));
        scheduler.retire_user_input_runs(&RunTarget::fixture(0), 4);
        let mut fresh = user_input_request(0, 2);
        let RunKind::UserInput(snapshot) = &mut fresh.kind else {
            unreachable!()
        };
        let snapshot = std::sync::Arc::make_mut(snapshot);
        snapshot.source_revision = 5;
        snapshot.start_gate = crate::tui::message::UserInputRunStartGate::fixture(5, &fresh.source);
        scheduler.request_arrived(fresh.clone());
        scheduler.retire_user_input_runs(&RunTarget::fixture(0), 4); // Delayed/repeated removal must not kill fresh work.
        scheduler.retire_user_input_runs(&RunTarget::fixture(0), 2);
        assert_eq!(scheduler.start_next(), Some(fresh));
        let retired = scheduler.retire_active().unwrap();
        assert!(!scheduler.requeue_retired(retired));
        assert_eq!(
            scheduler.request_arrived(user_input_request(0, 3)),
            RequestArrival::IgnoredStale
        );
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    #[test]
    fn user_input_removal_leaves_other_problem_and_sample_stress_work_untouched() {
        let mut with_pending = scheduler_with_three_pending();
        let pending_before = pending_ids(&with_pending);
        let active_before = with_pending.active_request();
        with_pending.retire_user_input_runs(&RunTarget::fixture(0), 4);
        assert_eq!(pending_ids(&with_pending), pending_before);
        assert_eq!(with_pending.active_request(), active_before);
        assert_invariants(&with_pending);
        for foreground in [
            request(0, 2),
            RunRequest {
                kind: RunKind::Stress {
                    base_seed: 42,
                    count: None,
                },
                ..request(0, 2)
            },
            user_input_request(1, 2),
        ] {
            let mut scheduler = RunScheduler::default();
            start(&mut scheduler, request(9, 1));
            scheduler.request_arrived(foreground.clone());
            scheduler.retire_user_input_runs(&RunTarget::fixture(0), 4);
            let retired = scheduler.retire_active().unwrap();
            assert!(scheduler.requeue_retired(retired));
            assert_eq!(scheduler.start_next(), Some(foreground));
            scheduler.retire_active().unwrap();
            assert_eq!(scheduler.start_next(), Some(request(9, 1)));
            scheduler.retire_active().unwrap();
            assert!(scheduler.start_next().is_none());
            assert_invariants(&scheduler);
        }
    }

    #[test]
    fn user_input_removal_does_not_change_active_attempt_join_identity() {
        let mut scheduler = RunScheduler::default();
        let old = user_input_request(0, 1);
        start(&mut scheduler, old.clone());
        scheduler.retire_user_input_runs(&RunTarget::fixture(0), 4);
        assert_eq!(scheduler.active_request(), Some(old));
        assert!(scheduler.start_next().is_none());
        let retired = scheduler.retire_active().unwrap();
        assert!(!scheduler.requeue_retired(retired));
        assert!(scheduler.start_next().is_none());
        assert_invariants(&scheduler);
    }

    fn scheduler_with_three_pending() -> RunScheduler {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, request(9, 1));
        scheduler.request_arrived(request(0, 2));
        scheduler.request_arrived(request(1, 3));
        scheduler.request_arrived(request(2, 4));
        scheduler.request_arrived(request(8, 5));

        // Xを完了させ、現在foregroundのYをactiveへ進めることで、
        // pending A/B/Cだけを自然なtransitionで構築する。
        assert!(scheduler.retire_active().is_some());
        assert_eq!(scheduler.start_next(), Some(request(8, 5)));
        assert_eq!(pending_ids(&scheduler), [(0, 2), (1, 3), (2, 4)]);
        scheduler
    }
}
