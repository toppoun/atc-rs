use super::*;

impl UserInputRunState {
    pub(crate) fn queued(
        run_id: RunId,
        snapshot: Arc<UserInputRunSnapshot>,
        source: SourceName,
    ) -> Self {
        Self {
            run_id,
            snapshot,
            source: Some(source),
            status: UserInputRunStatus::Queued,
            stdout: Arc::default(),
            stderr: Arc::default(),
            diagnostic: None,
            elapsed: None,
        }
    }

    pub(crate) fn started(&mut self) -> bool {
        if self.status != UserInputRunStatus::Queued {
            return false;
        }
        self.status = if self.language() == Some(Language::Cpp) {
            UserInputRunStatus::Compiling
        } else {
            UserInputRunStatus::Running
        };
        true
    }

    pub(crate) fn failed(&mut self, error: &str) {
        self.status = UserInputRunStatus::Failed;
        self.diagnostic = Some(Arc::new(error.to_owned()));
    }

    pub(crate) fn apply_event(&mut self, event: UserInputRunEvent) {
        match event {
            UserInputRunEvent::Running => self.status = UserInputRunStatus::Running,
            UserInputRunEvent::Finished(result) => {
                self.status = result.status;
                self.stdout = Arc::new(result.stdout);
                self.stderr = Arc::new(result.stderr);
                self.elapsed = Some(result.elapsed);
            }
        }
    }
}

impl UserInputReadyState {
    pub(super) fn discard_draft_run(&mut self) {
        self.runs
            .retain(|target, _| !matches!(target, UserInputRunTarget::Draft(_)));
        self.staged_runs
            .retain(|_, (run, _)| !matches!(run.snapshot.target, UserInputRunTarget::Draft(_)));
    }

    pub(super) fn remove_runs(&mut self, target: UserInputRunTarget) {
        self.runs.remove(&target);
        self.staged_runs
            .retain(|_, (run, _)| run.snapshot.target != target);
    }

    pub(super) fn clear_runs(&mut self) {
        self.runs.clear();
        self.staged_runs.clear();
    }

    pub(super) fn retain_runs(&mut self, keep: impl Fn(&UserInputRunState) -> bool) -> bool {
        let before = self.runs.len() + self.staged_runs.len();
        self.runs.retain(|_, run| keep(run));
        self.staged_runs
            .retain(|_, (run, lifetime)| !lifetime.is_retired() && keep(run));
        before != self.runs.len() + self.staged_runs.len()
    }

    fn run_target(&self, selection: UserInputSelection) -> UserInputRunTarget {
        match selection {
            UserInputSelection::Persisted(id) => UserInputRunTarget::Persisted(id),
            UserInputSelection::Draft => UserInputRunTarget::Draft(self.draft_generation),
        }
    }

    pub fn last_run(&self, selection: UserInputSelection) -> Option<&UserInputRunState> {
        let target = self.run_target(selection);
        self.staged_runs
            .values()
            .rev()
            .find(|(run, lifetime)| run.snapshot.target == target && !lifetime.is_retired())
            .map(|(run, _)| run)
            .or_else(|| self.runs.get(&target))
    }

    fn run_content(&self, target: UserInputRunTarget) -> Option<&str> {
        if let Some(edit) = &self.edit {
            match (target, edit.target) {
                (UserInputRunTarget::Draft(generation), UserInputEditTarget::Draft)
                    if generation == self.draft_generation =>
                {
                    return Some(&edit.buffer);
                }
                (UserInputRunTarget::Persisted(id), UserInputEditTarget::Persisted(edit_id))
                    if id == edit_id =>
                {
                    return Some(&edit.buffer);
                }
                _ => {}
            }
        }
        match target {
            UserInputRunTarget::Persisted(id) => self
                .persisted
                .iter()
                .find(|input| input.id == id)
                .map(|input| input.content.as_str()),
            UserInputRunTarget::Draft(_) => None,
        }
    }
}

impl ProblemState {
    pub(super) fn apply_user_input_results(
        &mut self,
        latest: Option<RunId>,
        runs: HashMap<UserInputRunTarget, UserInputRunState>,
    ) -> bool {
        let Some(ready) = self.user_inputs.ready_mut() else {
            return false;
        };
        let revision = self.source_revision;
        let selection = self.source.as_ref().map(SourceState::name);
        let before = ready.runs.len();
        ready.runs.retain(|target, local| {
            local.snapshot.source_revision == revision
                && (local.source.is_none()
                    || selection.is_none_or(|source| local.source.as_ref() == Some(source))
                        && runs
                            .get(target)
                            .is_some_and(|stored| stored.run_id == local.run_id))
        });
        let mut changed = ready.runs.len() != before;
        for run in runs.into_values() {
            changed |= self.apply_user_input_projection(run);
        }
        let ready = self
            .user_inputs
            .ready_mut()
            .expect("User Input remains ready");
        let before = ready.staged_runs.len();
        ready.staged_runs.retain(|id, (_, lifetime)| {
            !lifetime.is_retired() && latest.is_none_or(|latest| *id > latest)
        });
        changed |= before != ready.staged_runs.len();
        changed
    }

    fn apply_user_input_projection(&mut self, run: UserInputRunState) -> bool {
        let Some(ready) = self.user_inputs.ready_mut() else {
            return false;
        };
        let target = run.snapshot.target;
        let local = ready.runs.get(&target);
        let staged = ready
            .staged_runs
            .get(&run.run_id)
            .is_some_and(|(local, lifetime)| {
                local.snapshot == run.snapshot && !lifetime.is_retired()
            });
        let requires_local = self.own_request_id.is_some_and(|own| run.run_id <= own)
            || matches!(target, UserInputRunTarget::Draft(_));
        if run.snapshot.source_revision != self.source_revision
            || run.snapshot.problem_index != self.index
            || self
                .source
                .as_ref()
                .is_some_and(|source| Some(&source.name) != run.source.as_ref())
            || ready.run_content(target) != Some(run.snapshot.input.as_ref())
            || requires_local && !staged && !local.is_some_and(|local| local.run_id == run.run_id)
            || local == Some(&run)
        {
            return false;
        }
        ready.runs.insert(target, run);
        true
    }
}

impl WatchApp {
    // This explicit refresh is scoped to the clicked read-only ID. In particular it must not
    // replace another row's persisted content, which is the active editor's Save baseline.
    pub(in crate::tui) fn refresh_user_input_run_target(
        &mut self,
        problem: usize,
        id: u64,
        loaded: Result<Option<PersistedUserInputState>, String>,
    ) -> bool {
        let previous = self.displayed_detail_case();
        let state = &mut self.problems[problem];
        let Some(ready) = state.user_inputs.ready_mut() else {
            return false;
        };
        let Some(position) = ready.persisted.iter().position(|input| input.id == id) else {
            return false;
        };
        debug_assert!(
            !ready
                .edit
                .as_ref()
                .is_some_and(|edit| edit.target == UserInputEditTarget::Persisted(id))
        );
        let mut fallback_position = None;
        let available = match loaded {
            Ok(Some(input)) => {
                debug_assert_eq!(input.id, id);
                if ready.persisted[position] != input {
                    ready.remove_runs(UserInputRunTarget::Persisted(id));
                    ready.persisted[position] = input;
                }
                state.user_input_sync_notice = None;
                true
            }
            Ok(None) => {
                ready.persisted.remove(position);
                ready.remove_runs(UserInputRunTarget::Persisted(id));
                state.user_input_sync_notice = Some(Arc::new(format!(
                    "User Input {} was removed externally.",
                    position + 1
                )));
                if self.case_selection
                    == Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)))
                {
                    fallback_position = Some(position);
                }
                false
            }
            Err(error) => {
                state.user_input_sync_notice =
                    Some(Arc::new(format!("Could not refresh User Inputs: {error}")));
                false
            }
        };
        self.reconcile_user_input_selection(problem, fallback_position);
        self.reset_folds_if_displayed_case_changed(previous);
        self.invalidate_detail();
        available
    }

    // Called only after read-only sync, or directly for an editor's immutable buffer snapshot.
    pub(in crate::tui) fn enqueue_selected_user_input(&mut self) -> bool {
        self.disarm_user_input_delete();
        let Some(problem) = self.selected_problem() else {
            return false;
        };
        let Some(selection) = self.selected_user_input() else {
            return false;
        };
        let Some(ready) = self.problems[problem].user_inputs.ready() else {
            return false;
        };
        let target = ready.run_target(selection);
        let Some(input) = ready.run_content(target).map(str::to_owned) else {
            return false;
        };
        self.enqueue_user_input_snapshot(problem, target, &input)
    }

    pub(super) fn enqueue_user_input_snapshot(
        &mut self,
        problem: usize,
        target: UserInputRunTarget,
        input: &str,
    ) -> bool {
        if self.watch_generation_invalid {
            return false;
        }
        let state = &self.problems[problem];
        let source = state.source.as_ref().map(|source| source.name.clone());
        let snapshot = Arc::new(UserInputRunSnapshot {
            problem_index: state.index.clone(),
            target,
            input: Arc::from(input),
            source_revision: state.source_revision,
            start_gate: state.user_input_start_gate.clone(),
        });
        let Some(source) = source else {
            // Match the sample runner's source-selection prerequisite, but make failure visible
            // on this input rather than misreporting it as a User Input storage sync failure.
            let run_id = self.run_generation.next_run_id();
            self.problems[problem]
                .user_inputs
                .ready_mut()
                .expect("run target must be ready")
                .runs
                .insert(
                    target,
                    UserInputRunState {
                        run_id,
                        snapshot,
                        source: None,
                        status: UserInputRunStatus::Failed,
                        stdout: Arc::default(),
                        stderr: Arc::default(),
                        diagnostic: Some(Arc::new(
                            "No source is selected. Open or save a source file before running User Input."
                                .to_string(),
                        )),
                        elapsed: None,
                    },
                );
            self.invalidate_detail();
            return true;
        };
        let tracked = self.run_view.is_some();
        if !tracked {
            self.retire_user_input_runs();
            self.retire_other_stress_requests(problem);
        }
        let request = self.run_generation.request(
            &self.problems[problem].task_id,
            source.clone(),
            self.debug && source.language() == Language::Cpp,
            RunKind::UserInput(snapshot.clone()),
        );
        let state = &mut self.problems[problem];
        state.record_request(request.run_id);
        if !tracked {
            state.execution.queue_user_input();
        }
        let ready = state
            .user_inputs
            .ready_mut()
            .expect("run target must be ready");
        let run = UserInputRunState::queued(request.run_id, snapshot, source);
        if tracked {
            ready
                .staged_runs
                .insert(request.run_id, (run, request.source_lifetime.clone()));
        } else {
            ready.runs.insert(target, run);
        }
        self.pending_user_input_runs.push_back(request);
        // Never reset selection, editor cursor, input scroll, or folds on a result update.
        self.invalidate_detail();
        true
    }

    pub(in crate::tui) fn take_user_input_run_request(&mut self) -> Option<RunRequest> {
        self.pending_user_input_runs.pop_front()
    }

    pub(super) fn clear_selected_user_input_run(&mut self) {
        let Some(selection) = self.selected_user_input() else {
            return;
        };
        let Some(ready) = self.problems[self.selected_problem].user_inputs.ready_mut() else {
            return;
        };
        ready.remove_runs(ready.run_target(selection));
    }

    pub(super) fn retire_user_input_runs(&mut self) {
        let mut changed = false;
        for state in &mut self.problems {
            if let Some(ready) = state.user_inputs.ready_mut() {
                for run in ready.runs.values_mut().filter(|run| run.status.is_active()) {
                    run.status = UserInputRunStatus::Cancelled;
                    changed = true;
                }
            }
        }
        if changed {
            self.invalidate_detail();
        }
    }

    fn current_user_input_run_mut(
        &mut self,
        problem: usize,
        run_id: RunId,
    ) -> Option<&mut UserInputRunState> {
        let state = self.problems.get_mut(problem)?;
        let ready = state.user_inputs.ready_mut()?;
        let target = ready.runs.iter().find_map(|(target, run)| {
            (run.run_id == run_id
                && run.status.is_active()
                && run.snapshot.source_revision == state.source_revision
                && run.snapshot.problem_index == state.index
                && state.source.as_ref().map(|source| &source.name) == run.source.as_ref()
                && ready.run_content(*target) == Some(run.snapshot.input.as_ref()))
            .then_some(*target)
        })?;
        ready.runs.get_mut(&target)
    }

    pub(super) fn user_input_run_started(&mut self, problem: usize, run_id: RunId) -> bool {
        let Some(run) = self.current_user_input_run_mut(problem, run_id) else {
            return false;
        };
        if !run.started() {
            return false;
        }
        self.invalidate_detail();
        true
    }

    pub(super) fn user_input_run_failed(
        &mut self,
        problem: usize,
        run_id: RunId,
        error: &str,
    ) -> bool {
        let Some(run) = self.current_user_input_run_mut(problem, run_id) else {
            return false;
        };
        run.failed(error);
        self.invalidate_detail();
        true
    }

    pub fn user_input_run_event(
        &mut self,
        problem: usize,
        run_id: RunId,
        snapshot: &UserInputRunSnapshot,
        event: UserInputRunEvent,
    ) -> bool {
        let Some(run) = self.current_user_input_run_mut(problem, run_id) else {
            return false;
        };
        if run.snapshot.as_ref() != snapshot {
            return false;
        }
        run.apply_event(event);
        self.invalidate_detail();
        true
    }
}
