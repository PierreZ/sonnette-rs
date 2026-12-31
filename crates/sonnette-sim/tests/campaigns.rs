//! Bugs that are put in on purpose (`sonnette_sim::planted`), each of which a judge
//! must catch.

use sonnette_sim::judge;
use sonnette_sim::level::Level;
use sonnette_sim::planted::Break;
use sonnette_sim::system::{campaign_with, replay_with};
use sonnette_sim::workload::Shape;

/// How many seeds run before the test looks at them.
const ROUND: usize = 5;

/// The bug is caught in each of its campaigns.
fn is_caught(planted: Break, bound: usize) {
    for runs in planted.campaigns() {
        is_caught_in(planted, *runs, bound);
    }
}

/// Runs seeds with the bug, in rounds, until each of its judges has turned red, and
/// fails if one of them did not within `bound` seeds. The first seed that a judge
/// refused must be green without the bug.
fn is_caught_in(planted: Break, runs: (Shape, Level), bound: usize) {
    let mut left = Vec::from(planted.judges());
    let mut ran = 0;
    while !left.is_empty() {
        assert!(
            ran < bound,
            "{planted:?}, {runs:?}: {ran} seeds, none red for {left:?}"
        );
        let report = campaign_with(planted, runs, ROUND);
        ran += report.seeds;
        left.retain(|judge| {
            let judge = format!("judge {judge}: ");
            let mut red = report.red.iter();
            let Some((seed, cause)) = red.find(|(_, cause)| cause.contains(&judge)) else {
                return true;
            };
            let (_, why) = cause.split_once(&judge).expect("it is in there");
            let why = why.lines().next().unwrap_or_default();
            println!("{planted:?}, {runs:?}, at most {ran} seeds, {seed}: {judge}{why}");
            let sound = replay_with(planted, runs, false, *seed);
            assert!(sound.is_green(), "without {planted:?}: {sound}");
            false
        });
    }
}

#[test]
fn every_judge_has_a_bug_to_catch() {
    let caught = Break::ALL.map(Break::judges).concat();
    for judge in judge::ALL {
        assert!(caught.contains(&judge.name), "{}", judge.name);
    }
}

macro_rules! caught {
    ($($name:ident: $planted:ident within $bound:literal;)*) => {
        $(
            #[test]
            fn $name() {
                is_caught(Break::$planted, $bound);
            }
        )*

        #[test]
        fn every_bug_has_a_test() {
            assert_eq!(Break::ALL, [$(Break::$planted),*]);
        }
    };
}

caught! {
    a_grant_above_what_is_left: NoBound within 50;
    a_lease_without_a_margin: NoDriftMargin within 50;
    a_lease_that_counts_from_its_arrival: CountsFromArrival within 50;
    a_limit_after_the_lease: KeepsItsLimit within 50;
    a_pessimistic_client_that_admits: PessimisticIsSafe within 50;
    a_bucket_that_drops_nothing: NeverDropsTokens within 50;
    a_new_lease_in_learning_mode: GrantsWhileLearning within 50;
    an_allocator_that_does_not_learn: NeverLearns within 50;
    a_share_for_each_client: SharePerClient within 50;
    a_client_that_is_never_early: NeverEarly within 50;
    a_client_that_asks_once: AsksOnce within 50;
    a_group_that_is_no_group: EachResourceAlone within 50;
    an_answer_before_the_save: AnswersBeforeTheSave within 200;
    a_failed_save_that_is_not_tried_again: ForgetsAFailedSave within 200;
    a_storage_that_loses_a_lease: LosesALease within 100;
    a_start_without_a_pause: NeverPauses within 200;
    a_refusal_that_costs: ChargesARefusal within 50;
    a_budget_that_is_halved_once: HalvesOnce within 50;
    a_client_with_an_old_list: UsesAListLate within 50;
    a_new_owner_that_does_not_learn: NewOwnerNeverLearns within 200;
    a_missed_list: IgnoresAMissedList within 100;
    a_node_that_forgets_what_it_holds: ForgetsWhatItHolds within 50;
    a_node_that_outlives_its_lease: OutlivesItsLease within 50;
    a_node_that_keeps_its_capacity: KeepsItsCapacity within 50;
}
