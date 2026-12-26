use super::*;

const HALF_ONE: u16 = 0x3c00;

fn key(identity: u64) -> Key {
    let slot = |index| Slot { index, asset: 0x7000 + u64::from(index) };
    let range = |page: u64| Range { address: page << 16, bytes: 0x10_0000 };
    Key { identity, slots: [slot(0), slot(1)], weights: range(1), table: range(100) }
}

fn network() -> plan::Network {
    plan::Network { small: 4, gathered: 4, outputs: 8, input_ids: 0, output_ids: 16, products: Vec::new() }
}

/// A model on its way, as [`Models::first_sight`] leaves it: `recognise` wants the title's own steps, which aren't here.
fn copying(models: &mut Models<u32>, key: Key) -> Arc<Source> {
    let model = Model { key, features: Vec::new(), program: Vec::new(), scratch_halves: 0, inputs: 4, outputs: 8 };
    let source = Arc::new(Source { model, network: network(), tables: OnceLock::new() });
    models.add(key, Stage::Copying(source.clone()));
    source
}

fn bound(plan: u32) -> Arc<Bound<u32>> {
    let weights = Range { address: 0x1_0000, bytes: 4096 };
    Arc::new(Bound { plan, weights, inputs: 4, outputs: 8, trial: Default::default() })
}

fn left(found: Found<u32>) -> Option<Outcome> {
    match found {
        Found::Left(why) => Some(why),
        _ => None,
    }
}

fn answered(trial: &Arc<Trial>, verdict: Verdict) -> Change {
    assert_eq!(trial.next(), Next::Check);
    trial.ask().answer(verdict)
}

#[test]
fn only_the_words_for_on_turn_it_on() {
    assert!([Some("1"), Some(" on "), Some("TRUE"), Some("yes")].into_iter().all(asked));
    assert!(![None, Some(""), Some("0"), Some("off"), Some("2"), Some("swap")].into_iter().any(asked));
}

#[test]
fn halves_are_read_as_the_numbers_they_are() {
    for (half, value) in
        [(0x3c00, 1.0), (0xc000, -2.0), (0x3555, 0.333_251_95), (0x7bff, 65_504.0), (0x0001, 5.960_464_5e-8), (0x8000, 0.0)]
    {
        assert_eq!(from_half(half), value, "{half:#x}");
    }
    assert_eq!(from_half(0xfc00), f32::NEG_INFINITY);
    assert!(from_half(UNWRITTEN).is_nan());
}

#[test]
fn a_comparison_is_good_up_to_a_256th_of_the_largest_value() {
    // 2, and ours 1/256 of it off: 1 against 1 + 8/1024.
    let title = [0x4000, HALF_ONE, 0x8000];
    let same = compare(&[0x4000, HALF_ONE, 0], &title);
    assert_eq!((same.verdict, same.differing, same.largest, same.values), (Verdict::Good, 0, 2.0, 3), "both zeros are zero");
    let near = compare(&[0x4000, HALF_ONE + 8, 0], &title);
    assert_eq!((near.verdict, near.differing, near.furthest), (Verdict::Good, 1, 8.0 / 1024.0));
    let far = compare(&[0x4000, HALF_ONE + 9, 0], &title);
    assert_eq!((far.verdict, far.differing), (Verdict::TooFar, 1));
}

#[test]
fn a_comparison_tells_what_is_no_number_not_run_and_empty() {
    let nan = 0x7e00;
    for (ours, title, verdict) in [
        ([nan, HALF_ONE], [HALF_ONE, HALF_ONE], Verdict::NotANumber),
        ([HALF_ONE, HALF_ONE], [HALF_ONE, 0x7c00], Verdict::NotANumber),
        ([0xfc00, HALF_ONE], [0x7c00, HALF_ONE], Verdict::NotANumber),
        ([0x7e01, HALF_ONE], [nan, HALF_ONE], Verdict::Good),
        ([0x7c00, HALF_ONE], [0x7c00, HALF_ONE], Verdict::Good),
        ([UNWRITTEN, UNWRITTEN], [HALF_ONE, HALF_ONE], Verdict::NotRun),
        ([UNWRITTEN, HALF_ONE], [HALF_ONE, HALF_ONE], Verdict::NotANumber),
        ([HALF_ONE, HALF_ONE], [0, 0x8000], Verdict::Empty),
        ([0, 0], [0, 0], Verdict::Empty),
    ] {
        assert_eq!(compare(&ours, &title).verdict, verdict, "{ours:x?} {title:x?}");
    }
    assert_eq!(compare(&[], &[]).verdict, Verdict::NotRun);
    assert_eq!(compare(&[0], &[0, 0]).verdict, Verdict::NotRun);
}

#[test]
fn three_good_comparisons_in_a_row_make_a_model_ours_and_one_job_in_1024_is_compared_again() {
    let trial = Arc::new(Trial::default());
    assert_eq!(answered(&trial, Verdict::Good), Change::None);
    assert_eq!(answered(&trial, Verdict::Good), Change::None);
    assert_eq!(answered(&trial, Verdict::Good), Change::Trusted);
    for _ in 0..2 {
        for job in 1..CHECK_EVERY {
            assert_eq!(trial.next(), Next::Ours, "job {job}");
        }
        assert_eq!(answered(&trial, Verdict::Good), Change::None);
    }
}

#[test]
fn a_trusted_model_stays_ours_while_its_comparison_is_on_its_way() {
    let trial = Arc::new(Trial::default());
    (0..GOOD_NEEDED).for_each(|_| assert_ne!(answered(&trial, Verdict::Good), Change::Refused));
    (1..CHECK_EVERY).for_each(|_| assert_eq!(trial.next(), Next::Ours));
    assert_eq!(trial.next(), Next::Check);
    let asked = trial.ask();
    assert_eq!(trial.next(), Next::Ours);
    drop(asked);
    assert_eq!(trial.next(), Next::Check, "it never ran: the next job is compared");
}

#[test]
fn only_one_comparison_of_a_new_model_is_on_its_way() {
    let trial = Arc::new(Trial::default());
    assert_eq!(trial.next(), Next::Check);
    let asked = trial.ask();
    assert_eq!(trial.next(), Next::Title(Outcome::CheckWaits));
    drop(asked);
    assert_eq!(trial.next(), Next::Check);
}

#[test]
fn bad_comparisons_wait_longer_each_time_and_the_eighth_is_the_last() {
    let trial = Arc::new(Trial::default());
    answered(&trial, Verdict::Good);
    answered(&trial, Verdict::Good);
    for bad in 0..BAD_MOST {
        let verdict = [Verdict::TooFar, Verdict::NotANumber, Verdict::NotRun][bad as usize % 3];
        let last = bad + 1 == BAD_MOST;
        assert_eq!(answered(&trial, verdict), if last { Change::Refused } else { Change::None });
        if !last {
            for _ in 0..FIRST_GAP << bad {
                assert_eq!(trial.next(), Next::Title(Outcome::CheckGap), "after {} bad", bad + 1);
            }
        }
    }
    (0..100_000).for_each(|_| assert_eq!(trial.next(), Next::Title(Outcome::BadChecks)));
}

#[test]
fn a_trusted_model_with_a_bad_comparison_starts_over() {
    let trial = Arc::new(Trial::default());
    (0..GOOD_NEEDED).for_each(|_| assert_ne!(answered(&trial, Verdict::Good), Change::Refused));
    (1..CHECK_EVERY).for_each(|_| assert_eq!(trial.next(), Next::Ours));
    assert_eq!(answered(&trial, Verdict::TooFar), Change::Doubted);
    (0..FIRST_GAP).for_each(|_| assert_eq!(trial.next(), Next::Title(Outcome::CheckGap)));
    assert_eq!(answered(&trial, Verdict::Good), Change::None);
    assert_eq!(answered(&trial, Verdict::Good), Change::None);
    assert_eq!(answered(&trial, Verdict::Good), Change::Trusted);
}

#[test]
fn an_empty_output_of_the_titles_says_nothing_about_ours() {
    let trial = Arc::new(Trial::default());
    answered(&trial, Verdict::Good);
    for empty in 0..40 {
        assert_eq!(answered(&trial, Verdict::Empty), Change::None);
        let gap = (0..).find(|_| trial.next() == Next::Check).unwrap();
        assert_eq!(gap, (FIRST_GAP << empty.min(8)).min(EMPTY_GAP_MOST));
        // `next` said to compare: as if that job's had not run.
        drop(trial.ask());
    }
    assert_eq!(answered(&trial, Verdict::Good), Change::None);
    assert_eq!(answered(&trial, Verdict::Good), Change::Trusted);
}

#[test]
fn the_log_says_what_was_found_in_words() {
    let good = Comparison { values: 15_462, differing: 0, furthest: 0.0, largest: 1.5, verdict: Verdict::Good };
    assert_eq!(line(&good, Change::Trusted).unwrap(), "all 15462 values are the title's own; the model now runs as two jobs");
    assert_eq!(line(&good, Change::None), None);
    let near = Comparison { differing: 12, furthest: 0.001, ..good };
    let said = line(&near, Change::Trusted).unwrap();
    assert!(
        said.starts_with("12 of 15462 values differ from the title's, the furthest by 0.001000 (the largest value is 1.5000)"),
        "{said}"
    );
    let far = Comparison { verdict: Verdict::TooFar, ..near };
    assert!(line(&far, Change::Refused).unwrap().ends_with("the model stays with the title's own steps"));
    assert!(line(&far, Change::None).unwrap().ends_with("compared again later"));
    assert_eq!(line(&Comparison { verdict: Verdict::Empty, ..good }, Change::None), None);
    assert!(
        line(&Comparison { verdict: Verdict::NotRun, ..good }, Change::None).unwrap().starts_with("our programs wrote nothing")
    );
}

#[test]
fn a_job_is_cut_to_what_the_model_uses() {
    let bound = Bound { plan: (), weights: Range { address: 64, bytes: 100 }, inputs: 3, outputs: 8, trial: Default::default() };
    let job = |input, output| Job {
        key: key(1),
        input: Range { address: 0x1000, bytes: input },
        output: Range { address: 0x2000, bytes: output },
    };
    let [weights, input, output] = bound.cut(&job(4096, 4096)).unwrap();
    assert_eq!((weights, output), (bound.weights, Range { address: 0x2000, bytes: 16 }));
    assert_eq!(input.address, 0x1000);
    assert!((6..=8).contains(&input.bytes));
    assert_eq!(bound.cut(&job(2, 4096)), Err(Outcome::TooShort));
    assert_eq!(bound.cut(&job(4096, 14)), Err(Outcome::TooShort));
    let odd = Job { output: Range { address: 0x2001, bytes: 4096 }, ..job(4096, 4096) };
    assert_eq!(bound.cut(&odd), Err(Outcome::TooShort));
}

#[test]
fn a_model_goes_from_its_copy_to_its_plan() {
    let mut models = Models::<u32>::new();
    let none = |_: Arc<Source>| -> Arc<Made<u32>> { panic!("no plan is made yet") };
    assert!(matches!(models.find(&key(1), none), Found::Unknown));
    let source = copying(&mut models, key(1));
    assert_eq!(left(models.find(&key(1), none)), Some(Outcome::CopyWaits));
    source.tables.set(vec![1, 2, 3, 4]).unwrap();
    let made = Arc::new(OnceLock::new());
    assert_eq!(left(models.find(&key(1), |_| made.clone())), Some(Outcome::PlanWaits));
    assert_eq!(left(models.find(&key(1), none)), Some(Outcome::PlanWaits));
    let _ = made.set(Ok(bound(7)));
    for _ in 0..2 {
        let Found::Ready(bound) = models.find(&key(1), none) else { panic!() };
        assert_eq!(bound.plan, 7);
    }
    assert!(matches!(models.find(&key(2), none), Found::Unknown), "another model");
}

#[test]
fn a_model_without_a_plan_stays_the_titles() {
    let mut models = Models::<u32>::new();
    let source = copying(&mut models, key(1));
    source.tables.set(Vec::new()).unwrap();
    let made = Arc::new(OnceLock::new());
    let _ = made.set(Err(Outcome::PlanRefused));
    models.find(&key(1), |_| made);
    for _ in 0..3 {
        assert_eq!(left(models.find(&key(1), |_| panic!())), Some(Outcome::PlanRefused));
    }
}

#[test]
fn a_copy_whose_list_never_ran_is_asked_for_again() {
    let mut models = Models::<u32>::new();
    let source = copying(&mut models, key(1));
    assert_eq!(left(models.find(&key(1), |_| panic!())), Some(Outcome::CopyWaits));
    drop(source);
    assert!(matches!(models.find(&key(1), |_| panic!()), Found::Unknown));
}

#[test]
fn a_copy_that_failed_is_tried_once_more_after_a_while() {
    let mut models = Models::<u32>::new();
    models.copy_failed(key(1), Outcome::TablesNotMapped);
    for _ in 0..RETRY_AFTER {
        assert_eq!(left(models.find(&key(1), |_| panic!())), Some(Outcome::TablesNotMapped));
    }
    assert!(matches!(models.find(&key(1), |_| panic!()), Found::Unknown));
    models.copy_failed(key(1), Outcome::CopyNoMemory);
    for _ in 0..3 * RETRY_AFTER {
        assert_eq!(left(models.find(&key(1), |_| panic!())), Some(Outcome::CopyNoMemory));
    }
}

#[test]
fn another_network_is_refused_before_anything_is_copied() {
    let mut models = Models::<u32>::new();
    let model = || Model { key: key(1), features: vec![0; 64], program: vec![1; 64], scratch_halves: 100, inputs: 4, outputs: 8 };
    assert_eq!(models.first_sight(model(), |_, _| panic!("nothing to copy")), Outcome::OtherProgram);
    assert_eq!(left(models.find(&key(1), |_| panic!())), Some(Outcome::OtherProgram));
}

#[test]
fn a_model_is_forgotten_when_a_weight_slot_holds_another_asset() {
    let mut models = Models::<u32>::new();
    let _kept: Vec<_> = (0..3).map(|identity| copying(&mut models, key(identity))).collect();
    let as_they_were = |index: u32| 0x7000 + u64::from(index);
    models.keep_live(1, as_they_were);
    assert_eq!(models.entries.len(), 3);
    models.keep_live(2, |index| if index == 1 { 5 } else { as_they_were(index) });
    assert!(models.entries.is_empty());

    let _again = copying(&mut models, key(1));
    models.keep_live(2 + UNSWEPT_MOST, as_they_were);
    assert_eq!(models.entries.len(), 1);
    models.keep_live(3 + 2 * UNSWEPT_MOST, as_they_were);
    assert!(models.entries.is_empty(), "nobody looked for a while");
}

#[test]
fn the_seventeenth_model_takes_the_place_of_the_longest_unused() {
    let mut models = Models::<u32>::new();
    let _kept: Vec<_> = (0..16).map(|identity| copying(&mut models, key(identity))).collect();
    models.find(&key(0), |_| panic!());
    let _more = copying(&mut models, key(16));
    assert_eq!(models.entries.len(), MODELS);
    assert!(matches!(models.find(&key(1), |_| panic!()), Found::Unknown));
    assert_eq!(left(models.find(&key(0), |_| panic!())), Some(Outcome::CopyWaits));
}

#[test]
fn the_counts_are_said_in_words_now_and_then() {
    count(Outcome::TitleRefused, 3);
    count(Outcome::TitleRefused, 2);
    assert!(summary().contains("5 the title did not start it"), "{}", summary());
    let due: Vec<u64> = (0..=50_000).filter(|&run| summary_due(run)).collect();
    assert_eq!(due, [256, 512, 1024, 2048, 4096, 8192, 16_384, 32_768, 49_152]);
}
