# Testing

A test is a function marked `#[test]`, in a file whose name ends in `_test.paco`. It
passes when it returns and fails when it panics.

```paco
module main;

use stdlib::test;

fn divide(a: i64, b: i64) -> Option<i64> {
    if b == 0 { None } else { Some(a / b) }
}

#[test]
fn divides() {
    test::assert_eq(divide(7, 2), Some(3));
    test::assert(divide(8, 2) == Some(4), "8 / 2 is 4");
}

#[test]
fn has_no_result_for_zero() {
    test::assert_none(divide(1, 0));
}

#[test]
#[should_panic]
fn indexing_past_the_end_panics() {
    let items: Vec<i64> = Vec::new();
    print(items[0]);
}
```

Usually the test file holds only the tests. In a project it belongs to the module of
its directory, whose private items it can use. Outside a project it is
compiled alone, and imports what it tests: `use sums;`. A file under `tests/` is compiled on its own, and sees only what is
`pub`.

```
paco test                      every test under the current directory
paco test src/parser           the tests under a directory, or in a file
paco test . divides            the tests whose name contains `divides`
paco test --json               one JSON object per test
paco test --bench              the benchmarks instead of the tests
```

- Each test runs in a process of its own, and a failure shows what it printed.
- A `#[test]` function elsewhere than in a `_test.paco` file is `PACO-E1002`.

## Assertions

They are in `stdlib::test`, and the message is optional.

| Assertion | Passes when |
|---|---|
| `assert(condition)`, `assert_true(..)`, `assert_false(..)` | the condition holds, or doesn't |
| `assert_eq(a, b)`, `assert_ne(a, b)` | the values are equal, or not |
| `assert_some(option)`, `assert_none(option)` | |
| `assert_ok(result)`, `assert_err(result)` | |

They only read their arguments. A failure of `assert_eq` shows both values.

## Benchmarks

`b.iter(f)` calls the closure until the time per call is reliable.

```paco
module main;

fn sum_to(n: i64) -> i64 {
    let mut sum = 0;
    for i in 0..n {
        sum += i;
    }
    sum
}

#[bench]
fn bench_sum(b: &mut Bencher) {
    b.iter(|| sum_to(1000));
}
```
