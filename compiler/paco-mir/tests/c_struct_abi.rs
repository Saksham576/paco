//! What each C calling convention does with a struct passed by value.

use paco_mir::{AbiReg, CAbi, PassMode, SigAbi, TypeLayouts, classify_signature};
use paco_types::{IntWidth, Type};

use AbiReg::{F32, F64, Int};

const LINUX_ARM: CAbi = CAbi::Aapcs64 { apple: false };
const APPLE_ARM: CAbi = CAbi::Aapcs64 { apple: true };

const SOURCE: &str = "
    #[repr(C)] struct Ints { a: i32, b: i32 }
    #[repr(C)] struct Longs { a: i64, b: i64 }
    #[repr(C)] struct Doubles { a: f64, b: f64 }
    #[repr(C)] struct Floats { a: f32, b: f32, c: f32, d: f32 }
    #[repr(C)] struct Mixed { a: i64, b: f64 }
    #[repr(C)] struct Large { a: i64, b: i64, c: i64 }
    #[repr(C)] struct Bytes { a: u8, b: u8, c: u8 }
    #[repr(C)] struct Array { v: [f32; 3] }
    #[repr(C)] struct Point { x: f32, y: f32 }
    #[repr(C)] struct Nested { at: Point, n: i32 }
    #[repr(C)] union Number { i: i64, d: f64 }
    #[repr(C)] union Real { one: f32, all: [f32; 4] }
    #[repr(C)] struct FourDoubles { v: [f64; 4] }";

fn classify(params: &[Type], ret: &Type, abi: CAbi) -> SigAbi {
    let module = crate::type_layout::parsed_module(SOURCE);
    classify_signature(params, ret, &TypeLayouts::from_module(&module), abi)
}

fn named(name: &str) -> Type {
    Type::Struct(name.to_string(), Vec::new())
}

fn longs(count: usize) -> Vec<Type> {
    vec![Type::Int(IntWidth::I64); count]
}

/// The mode of a `name` passed after `before` integers.
fn param(before: usize, name: &str, abi: CAbi) -> PassMode {
    let mut params = longs(before);
    params.push(named(name));
    classify(&params, &Type::Unit, abi).params.remove(before)
}

fn direct(pieces: &[AbiReg]) -> PassMode {
    PassMode::Direct(pieces.to_vec())
}

const SRET: PassMode = PassMode::Indirect { sret: true, pointer_on_stack: false };
const POINTER: PassMode = PassMode::Indirect { sret: false, pointer_on_stack: false };

fn block(size: u64) -> PassMode {
    PassMode::Stack { size, align: 8, pieces: Vec::new(), skipped: 0 }
}

#[test]
fn each_shape_is_split_as_its_target_splits_it() {
    let cases: [(&str, PassMode, PassMode, PassMode); 12] = [
        ("Ints", direct(&[Int]), direct(&[Int]), direct(&[Int])),
        ("Longs", direct(&[Int, Int]), direct(&[Int, Int]), POINTER),
        ("Doubles", direct(&[F64, F64]), direct(&[F64, F64]), POINTER),
        ("Floats", direct(&[F64, F64]), direct(&[F32, F32, F32, F32]), POINTER),
        ("Mixed", direct(&[Int, F64]), direct(&[Int, Int]), POINTER),
        ("Large", block(24), POINTER, POINTER),
        ("Bytes", direct(&[Int]), direct(&[Int]), POINTER),
        ("Array", direct(&[F64, F64]), direct(&[F32, F32, F32]), POINTER),
        ("Nested", direct(&[F64, Int]), direct(&[Int, Int]), POINTER),
        ("Number", direct(&[Int]), direct(&[Int]), direct(&[Int])),
        ("Real", direct(&[F64, F64]), direct(&[F32, F32, F32, F32]), POINTER),
        ("FourDoubles", block(32), direct(&[F64, F64, F64, F64]), POINTER),
    ];
    for (name, sysv, arm, windows) in cases {
        for (abi, expected) in
            [(CAbi::SysV, sysv), (LINUX_ARM, arm.clone()), (APPLE_ARM, arm), (CAbi::Windows, windows)]
        {
            assert_eq!(param(0, name, abi), expected, "{name} under {abi:?}");
            let returned = match expected {
                PassMode::Direct(_) => expected,
                _ => SRET,
            };
            assert_eq!(classify(&[], &named(name), abi).ret, returned, "{name} returned under {abi:?}");
        }
    }
}

#[test]
fn a_struct_that_runs_out_of_registers_goes_on_the_stack_whole() {
    assert_eq!(param(6, "Longs", CAbi::SysV), block(16));
    assert_eq!(param(6, "Longs", LINUX_ARM), direct(&[Int, Int]));
    let stack = |skipped| PassMode::Stack { size: 16, align: 8, pieces: vec![Int, Int], skipped };
    assert_eq!(param(8, "Longs", LINUX_ARM), stack(0));
    assert_eq!(param(7, "Longs", LINUX_ARM), stack(1));

    let on_stack = PassMode::Indirect { sret: false, pointer_on_stack: true };
    assert_eq!(param(8, "Large", LINUX_ARM), on_stack);
    assert_eq!(param(4, "Longs", CAbi::Windows), on_stack);
    assert_eq!(param(4, "Ints", CAbi::Windows), PassMode::Stack { size: 8, align: 8, pieces: vec![Int], skipped: 0 });
}

#[test]
fn system_v_leaves_an_untaken_register_to_later_parameters_and_arm_does_not() {
    let mut params = longs(5);
    params.extend([named("Longs"), Type::Int(IntWidth::I64)]);
    assert_eq!(classify(&params, &Type::Unit, CAbi::SysV).params[5..], [block(16), direct(&[Int])]);

    let mut params = longs(7);
    params.extend([named("Longs"), Type::Int(IntWidth::I64)]);
    let last = classify(&params, &Type::Unit, LINUX_ARM).params.remove(8);
    assert_eq!(last, PassMode::Stack { size: 8, align: 8, pieces: vec![Int], skipped: 0 });
}

#[test]
fn floats_on_the_arm_stack_are_packed_as_in_memory() {
    let params = vec![named("Floats"), named("Array"), named("Array")];
    let last = |abi| classify(&params, &Type::Unit, abi).params.remove(2);
    assert_eq!(last(LINUX_ARM), PassMode::Stack { size: 16, align: 8, pieces: vec![F64, F64], skipped: 1 });
    assert_eq!(last(APPLE_ARM), PassMode::Stack { size: 12, align: 4, pieces: vec![F32, F32, F32], skipped: 1 });
}

#[test]
fn the_hidden_result_pointer_takes_an_argument_register_except_on_arm() {
    let after = |count, abi| {
        let mut params = longs(count);
        params.push(named("Ints"));
        classify(&params, &named("Large"), abi).params.remove(count)
    };
    assert_eq!(after(5, CAbi::SysV), block(8));
    assert!(matches!(after(3, CAbi::Windows), PassMode::Stack { .. }));
    assert_eq!(after(7, LINUX_ARM), direct(&[Int]));
}

#[test]
fn a_triple_names_its_convention() {
    for (triple, abi) in [
        ("x86_64-unknown-linux-musl", CAbi::SysV),
        ("x86_64-apple-darwin", CAbi::SysV),
        ("aarch64-unknown-linux-gnu", LINUX_ARM),
        ("aarch64-apple-darwin", APPLE_ARM),
        ("arm64-apple-macosx11.0", APPLE_ARM),
        ("x86_64-pc-windows-msvc", CAbi::Windows),
    ] {
        assert_eq!(CAbi::of(triple), abi, "{triple}");
    }
}
