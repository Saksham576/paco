//! A matrix type with its extents in const parameters has its shapes checked
//! at compile time; only `Dyn` extents are checked at run time, and a mismatch
//! there is an `Err`.

use std::process::Command;

use clap::Parser;
use paco_driver::{Cli, run};

use crate::scratch::write_temp_paco;

/// A small stand-in for `github.com/pacolang/math`'s `Matrix`.
const MATRIX: &str = "
struct ShapeError {
    axis: i64,
    expected: i64,
    found: i64,
}

struct Matrix<const R: int, const C: int> {
    data: []float,
    rows: i64,
    cols: i64,

    pub fn zeros() -> Self {
        Matrix { data: slice_of_zeros<float>(R * C), rows: R, cols: C }
    }

    pub fn with_shape(rows: i64, cols: i64) -> Result<Self, ShapeError> {
        if R >= 0 && R != rows {
            return Err(ShapeError { axis: 0, expected: R, found: rows })
        }
        if C >= 0 && C != cols {
            return Err(ShapeError { axis: 1, expected: C, found: cols })
        }
        Ok(Matrix { data: slice_of_zeros<float>(rows * cols), rows: rows, cols: cols })
    }

    pub fn add(&self, other: &Self) -> Result<Self, ShapeError> {
        self.checked_add(other)
    }

    pub fn checked_add<const R2: int, const C2: int>(&self, other: &Matrix<R2, C2>) -> Result<Self, ShapeError> {
        if self.rows != other.rows {
            return Err(ShapeError { axis: 0, expected: self.rows, found: other.rows })
        }
        Matrix<R, C>::with_shape(self.rows, self.cols)
    }

    pub fn mul<const N: int>(&self, other: &Matrix<C, N>) -> Result<Matrix<R, N>, ShapeError> {
        Ok(Matrix { data: slice_of_zeros<float>(self.rows * other.cols), rows: self.rows, cols: other.cols })
    }
}
";

fn check(name: &str, source: &str) -> Result<(), String> {
    let file = write_temp_paco(name, &format!("{MATRIX}{source}"));
    let result = run(Cli::try_parse_from(["paco", "check", file.to_str().expect("temp path should be UTF-8")])
        .expect("command line should parse"));
    result.map(|_| ())
}

#[test]
fn adding_matrices_of_different_static_shapes_is_a_compile_error() {
    let error = check(
        "add",
        "fn main() {\n    let a = Matrix<2, 3>::zeros();\n    let b = Matrix<3, 2>::zeros();\n    let c = a + &b;\n}\n",
    )
    .unwrap_err();
    assert!(error.contains("PACO-E0336"), "{error}");
    assert!(error.contains("Matrix<2, 3>"), "{error}");
}

#[test]
fn multiplying_matrices_with_disagreeing_inner_dimensions_is_a_compile_error() {
    let error = check(
        "mul",
        "fn main() {\n    let a = Matrix<2, 3>::zeros();\n    let b = Matrix<2, 2>::zeros();\n    let c = a * &b;\n}\n",
    )
    .unwrap_err();
    assert!(error.contains("PACO-E0336"), "{error}");
    assert!(error.contains("expected `3`, found `2`"), "{error}");
}

#[cfg_attr(not(feature = "llvm"), ignore = "needs the LLVM backend (the `llvm` feature)")]
#[test]
fn a_dyn_mismatch_is_an_err_in_both_backends() {
    let source = "
fn main() {
    match Matrix<Dyn, 2>::with_shape(3, 2) {
        Result::Ok(a) => match Matrix<Dyn, 2>::with_shape(4, 2) {
            Result::Ok(b) => match a.checked_add(&b) {
                Result::Ok(sum) => print(sum.rows),
                Result::Err(e) => {
                    print(e.axis);
                    print(e.expected);
                    print(e.found)
                }
            },
            Result::Err(e) => print(-1),
        },
        Result::Err(e) => print(-2),
    }
    match Matrix<2, 2>::with_shape(2, 5) {
        Result::Ok(m) => print(m.cols),
        Result::Err(e) => print(e.axis),
    }
}
";
    let file = write_temp_paco("dyn", &format!("{MATRIX}{source}"));
    let run_output = run(Cli::try_parse_from(["paco", "run", file.to_str().unwrap()]).unwrap()).unwrap();
    assert_eq!(run_output.stdout, "0\n3\n4\n1\n");
    run(Cli::try_parse_from(["paco", "build", "--release", "--backend", "llvm", file.to_str().unwrap()]).unwrap())
        .unwrap();
    let binary = file.with_extension(std::env::consts::EXE_EXTENSION);
    let compiled = Command::new(&binary).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&compiled.stdout), run_output.stdout);
}
