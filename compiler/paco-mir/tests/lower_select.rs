use paco_diag::Reporter;
use paco_mir::{Constant, Operand, Profile, Terminator, TypeRegistry};
use paco_span::SourceMap;
use paco_syntax::ast::Item;
use paco_syntax::{lex::lex, parse::parse_module};
use paco_types::{IntWidth, infer_module};

fn lower_main(source: &str) -> paco_mir::Body {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", source);
    let mut reporter = Reporter::new();
    let tokens = lex(sources.source(file).expect("source map should hold the file just added"), file, &mut reporter);
    let module = parse_module(&tokens, &mut reporter).expect("source should parse");
    let layouts = paco_mir::TypeLayouts::from_module(&module);
    assert!(!reporter.has_errors(), "{}", reporter.emit_to_string(&sources));

    let typed = infer_module(&module, &mut reporter).expect("module should type-check");
    let drops = paco_borrow::analyze_module(&module, &mut reporter).expect("module should borrow-check");
    let registry = TypeRegistry::from_module(&module);
    let function = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(function) if function.name == "main" => Some(function),
            _ => None,
        })
        .expect("source should define `main`");

    paco_mir::lower_function(function, &typed, &registry, &drops, &layouts, Profile::Debug).0
}

const RESULT: &str = "enum Result<T, E> { Ok(T), Err(E) }";

/// The third argument of the body's only `paco_rt_select` call.
fn select_limit(body: &paco_mir::Body) -> &Operand {
    let calls: Vec<_> = body
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator {
            Terminator::Call { target, args, .. } if target.0 == "paco_rt_select" => Some(args),
            _ => None,
        })
        .collect();
    let [args] = calls[..] else { panic!("expected one `paco_rt_select` call, found {}", calls.len()) };
    &args[2]
}

fn lower_arms(arms: &str) -> paco_mir::Body {
    lower_main(&format!(
        "{RESULT}
        fn main() {{
            let (tx, rx) = channel<i64>(capacity: 1);
            let value = select {{ {arms} }};
        }}"
    ))
}

#[test]
fn a_default_arm_makes_the_select_try_once() {
    let body = lower_arms("v = rx.recv() => 1, r = tx.send(3) => 2, default => 0");
    assert_eq!(*select_limit(&body), Operand::Constant(Constant::Int(0, IntWidth::I64)));
}

#[test]
fn without_default_or_timeout_the_select_waits_without_limit() {
    let body = lower_arms("v = rx.recv() => 1");
    assert_eq!(*select_limit(&body), Operand::Constant(Constant::Int(-1, IntWidth::I64)));
}
