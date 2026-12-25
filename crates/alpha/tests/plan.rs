use tickwork_alpha::{Inputs, Plan, evaluate};

fn run(formula: &str, days: usize, names: usize, x: &[f64]) -> Vec<f64> {
    let plan = Plan::compile(&[formula]).unwrap();
    let inputs = Inputs { days, names, fields: [x; 6], extra: [None; 4] };
    evaluate(&plan, &inputs).unwrap().remove(0)
}

const N: f64 = f64::NAN;

fn same(a: &[f64], b: &[f64]) {
    assert!(
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a == b || (a.is_nan() && b.is_nan())),
        "{a:?} != {b:?}"
    );
}

#[test]
fn equal_subexpressions_are_one_node() {
    let plan = Plan::compile(&["rank(close * volume) - 1", "delay(volume * close, 1) + rank(close*volume)"]);
    let plan = plan.unwrap();
    // close, volume, their product, rank, 1, the difference, delay, the sum
    assert_eq!(plan.nodes.len(), 8);
    assert!(plan.written > plan.nodes.len());
}

#[test]
fn ranks_average_ties_and_skip_what_is_missing() {
    same(&run("rank(close)", 1, 5, &[2.0, 1.0, N, 2.0, 5.0]), &[0.625, 0.25, N, 0.625, 1.0]);
}

#[test]
fn rolling_operations_need_the_whole_window() {
    let x = [1.0, 3.0, N, 2.0, 2.0, 7.0];
    same(&run("sum(close, 2)", 6, 1, &x), &[N, 4.0, N, N, 4.0, 9.0]);
    same(&run("ts_argmax(close, 3)", 6, 1, &x), &[N, N, N, N, N, 3.0]);
    same(&run("ts_rank(close, 2)", 6, 1, &x), &[N, 1.0, N, N, 0.75, 1.0]);
    same(&run("decay_linear(close, 2)", 6, 1, &x), &[N, 7.0 / 3.0, N, N, 2.0, 16.0 / 3.0]);
    same(
        &run("correlation(close, close, 3)", 6, 1, &[4.0, 4.0, 4.0, 1.0, 2.0, 3.0]),
        &[N, N, N, 1.0, 1.0, 1.0],
    );
}

#[test]
fn a_missing_input_stays_missing() {
    let x = [N, -1.0, 4.0];
    same(&run("close > 0 ? 1 : 2", 3, 1, &x), &[N, 2.0, 1.0]);
    same(&run("close ^ 0", 3, 1, &x), &[N, 1.0, 1.0]);
    same(&run("log(close) + -close^2", 3, 1, &x), &[N, N, 4f64.ln() - 16.0]);
    same(&run("max(close, 2 * 1)", 3, 1, &x), &[N, N, 4.0]);
}

#[test]
fn mistakes_are_named() {
    for (formula, word) in [
        ("rank(close", "expected"),
        ("delay(close, volume)", "window"),
        ("close ? 1 : 2", "condition"),
        ("indneutralize(close, volume)", "classification"),
        ("indneutralize(close)", "number of arguments"),
        ("rank(sector)", "classification"),
        ("industry + 1", "classification"),
        ("IndClass.region", "unknown name"),
        ("foo(close)", "unknown function"),
        (&"(".repeat(100_000), "deeply"),
        (&"-".repeat(100_000), "deeply"),
    ] {
        let error = Plan::compile(&[formula]).unwrap_err().0;
        assert!(error.contains(word), "{error}");
    }
}

#[test]
fn neutralising_takes_out_each_classs_mean_of_the_day() {
    // Two days of five instruments; the classes change between the days.
    let x = [1.0, 3.0, 10.0, N, 14.0, 2.0, 4.0, 6.0, 8.0, 10.0];
    let class = [0.0, 0.0, 1.0, 1.0, 1.0, 5.0, 2.0, 5.0, N, 2.0];
    let plan =
        Plan::compile(&["indneutralize(close, IndClass.sector)", "indneutralize(close, sector)"]).unwrap();
    let mut inputs = Inputs { days: 2, names: 5, fields: [&x; 6], extra: [None, Some(&class), None, None] };
    let out = evaluate(&plan, &inputs).unwrap();
    same(&out[0], &[-1.0, 1.0, -2.0, N, 2.0, -2.0, -3.0, 2.0, N, 3.0]);
    same(&out[0], &out[1]);
    inputs.extra = [None; 4];
    let error = evaluate(&plan, &inputs).unwrap_err().0;
    assert!(error.contains("indclass.sector") && error.contains("does not have"), "{error}");
}
