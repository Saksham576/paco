use paco_diag::Reporter;
use paco_mir::{Body, Profile, Rvalue, Statement, Terminator, TypeRegistry};
use paco_span::SourceMap;
use paco_syntax::ast::Item;
use paco_syntax::{lex::lex, parse::parse_module};
use paco_types::infer_module;

/// `main`, the `iter fn` and its resume function.
fn lower_module(source: &str) -> (Body, Body, Body) {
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

    let iter_fn = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(function) if function.is_iter => Some(function),
            _ => None,
        })
        .expect("source should define an `iter fn`");
    let main = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(function) if function.name == "main" => Some(function),
            _ => None,
        })
        .expect("source should define `main`");

    let lower = |function| paco_mir::lower_function(function, &typed, &registry, &drops, &layouts, Profile::Debug);
    let (constructor, outlined) = lower(iter_fn);
    let [(_, resume)] = <[_; 1]>::try_from(outlined).expect("an `iter fn` has one resume function");
    (lower(main).0, constructor, resume)
}

const COUNTS_UP: &str = r#"
    enum Option { Some(i64), None }

    iter fn counts_up(start: i64) -> i64 {
        yield start;
        yield start + 1
    }

    fn main() {
        let g = counts_up(5);
        let first = g.next();
    }
"#;

#[test]
fn the_body_of_an_iter_fn_becomes_a_resume_function_that_suspends_at_each_yield() {
    let (_, _, resume) = lower_module(COUNTS_UP);
    assert_eq!(resume.param_count, paco_mir::generator::RESUME_PARAMS);
    assert_eq!(resume.generator_params, Some(1));
    assert_eq!(resume.return_ty, paco_types::Type::Bool);
    let yields = resume.blocks.iter().filter(|block| matches!(block.terminator, Terminator::Yield { .. }));
    assert_eq!(yields.count(), 2);
}

#[test]
fn calling_an_iter_fn_only_makes_the_generator() {
    let (main, constructor, _) = lower_module(COUNTS_UP);
    let statements = constructor.blocks.iter().flat_map(|block| &block.statements);
    let new = statements.filter(
        |statement| matches!(statement, Statement::Assign(_, Rvalue::Generator { args, .. }) if args.len() == 1),
    );
    assert_eq!(new.count(), 1);
    let nexts = main.blocks.iter().filter(|block| matches!(block.terminator, Terminator::CallIndirect { .. }));
    assert_eq!(nexts.count(), 1, "`next` calls the resume function through the generator");
}
