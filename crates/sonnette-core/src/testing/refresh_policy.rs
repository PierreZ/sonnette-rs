use crate::{DemandChange, RefreshPolicy, RefreshState, Timestamp};

/// The contract of [`RefreshPolicy`], for every order of `times` as the last
/// request, its answer or its failure, and the current time, and for each of
/// `intervals` as the smallest refresh interval granted:
///
/// - the next request is never before the last one;
/// - after a failure, and unless a resource was added, it waits for at least
///   the backoff, whatever the change of demand;
/// - the same state gives the same time.
///
/// `backoff` declares the shortest wait after the `n`-th failure in a row,
/// where `n` counts from zero. For a policy without a backoff it gives zero.
///
/// Give it a few times and intervals, some close and some far apart.
///
/// Source: `docs/design/api.md`, "Conformance suites"; Doorman
/// client.go:313-396.
///
/// # Panics
///
/// When the implementation breaks the contract, or when `times` is empty.
pub fn refresh_policy<I: Timestamp>(
    policy: &(impl RefreshPolicy<I> + ?Sized),
    backoff: impl Fn(u32) -> I::Duration,
    times: &[I],
    intervals: &[I::Duration],
) {
    assert!(!times.is_empty(), "the suite needs times");
    let states = states(times, intervals);
    let answers: Vec<I> = states
        .iter()
        .map(|state| policy.next_request(state))
        .collect();
    for (state, &next) in states.iter().zip(&answers) {
        assert!(
            state.last_request.is_none_or(|last| next >= last),
            "the next request must not be before the last one: {next:?} for {state:?}"
        );
        if let (Some(retries), Some(failed), false) = (
            state.failures.checked_sub(1),
            state.last_failure,
            state.resource_added,
        ) {
            let earliest = failed.saturating_add(backoff(retries));
            assert!(
                next >= earliest,
                "a failure must not shorten the wait below the backoff: \
                 {next:?} is before {earliest:?} for {state:?}"
            );
        }
        // After all the others, so that a state that changes shows.
        assert_eq!(
            policy.next_request(state),
            next,
            "the same state must give the same time: {state:?}"
        );
    }
}

/// Every state that a client can be in when no request waits for an answer.
fn states<I: Timestamp>(times: &[I], intervals: &[I::Duration]) -> Vec<RefreshState<I>> {
    let mut histories = Vec::new();
    for &now in times {
        let never = RefreshState {
            now,
            last_request: None,
            last_response: None,
            refresh_interval: None,
            failures: 0,
            last_failure: None,
            resource_added: false,
            demand_change: DemandChange::NONE,
        };
        histories.push(never);
        for &ended in times.iter().filter(|&&ended| ended <= now) {
            for &asked in times.iter().filter(|&&asked| asked <= ended) {
                let asked = RefreshState {
                    last_request: Some(asked),
                    ..never
                };
                let grants = || core::iter::once(None).chain(intervals.iter().copied().map(Some));
                histories.extend(grants().map(|refresh_interval| RefreshState {
                    last_response: Some(ended),
                    refresh_interval,
                    ..asked
                }));
                for failures in [1, 2, 3, 10, 100, u32::MAX] {
                    let failed = RefreshState {
                        failures,
                        last_failure: Some(ended),
                        ..asked
                    };
                    // Never answered, or answered before the last request.
                    histories.push(failed);
                    histories.extend(grants().map(|refresh_interval| RefreshState {
                        last_response: asked.last_request,
                        refresh_interval,
                        ..failed
                    }));
                }
            }
        }
    }
    let changes = [(1_u64, 1), (10, 11), (1, 2), (2, 1), (0, 1), (1, 0)]
        .map(|(before, now)| DemandChange::between(before, now));
    let mut states = Vec::new();
    for history in histories {
        for resource_added in [false, true] {
            states.extend(changes.map(|demand_change| RefreshState {
                resource_added,
                demand_change,
                ..history
            }));
        }
    }
    states
}

#[cfg(test)]
mod tests {
    use super::refresh_policy;
    use crate::{DemandChange, DoormanRefresh, Nanos, NanosDuration, RefreshPolicy, RefreshState};
    use core::cell::Cell;

    fn run(policy: &dyn RefreshPolicy<Nanos>) {
        refresh_policy(
            policy,
            |_| NanosDuration::from_secs(1),
            &[0, 3, 10, 100].map(Nanos::from_secs),
            &[1, 16].map(NanosDuration::from_secs),
        );
    }

    /// Changes the answer of the default policy.
    struct Broken<F>(F);

    impl<F: Fn(&RefreshState<Nanos>, Nanos) -> Nanos> RefreshPolicy<Nanos> for Broken<F> {
        fn next_request(&self, state: &RefreshState<Nanos>) -> Nanos {
            (self.0)(state, DoormanRefresh::default().next_request(state))
        }
    }

    #[test]
    fn the_default_policy_conforms_as_a_trait_object() {
        run(&Broken(|_: &RefreshState<Nanos>, next| next));
    }

    #[test]
    #[should_panic(expected = "must not be before the last one")]
    fn a_request_before_the_last_one_is_refused() {
        run(&Broken(
            |state: &RefreshState<Nanos>, next| {
                if state.failures == 0 { Nanos(0) } else { next }
            },
        ));
    }

    #[test]
    #[should_panic(expected = "must not shorten the wait below the backoff")]
    fn a_change_of_demand_that_skips_the_backoff_is_refused() {
        run(&Broken(|state: &RefreshState<Nanos>, next| {
            if state.demand_change > DemandChange::NONE {
                state.now
            } else {
                next
            }
        }));
    }

    #[test]
    #[should_panic(expected = "must give the same time")]
    fn a_state_that_changes_is_refused() {
        let calls = Cell::new(0);
        run(&Broken(|_: &RefreshState<Nanos>, next: Nanos| {
            calls.set(calls.get() + 1);
            Nanos(next.0 + calls.get())
        }));
    }
}
