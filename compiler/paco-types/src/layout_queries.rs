//! `size_of<T>()`, `align_of<T>()` and `offset_of<T>(field)`: the layout of a
//! type as an `i64`, known at compile time.

use std::collections::HashMap;

use paco_diag::{Diagnostic, Reporter};
use paco_span::Span;
use paco_syntax::ast::{Expr, Literal, OFFSET_OF, Ty};

use crate::{
    FunctionContext, IntWidth, Program, Type, bind_type_args, boxes, field_is_visible, infer_expr,
    instantiated_struct_fields, record_call_generics, report_private_field,
};

const TYPE_PARAM: &str = "T";

pub fn is_layout_query(name: &str) -> bool {
    matches!(name, "size_of" | "align_of" | OFFSET_OF)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn infer(
    call: &Expr,
    name: &str,
    type_args: &[Ty],
    args: &[Expr],
    span: Span,
    program: &Program,
    context: &mut FunctionContext<'_>,
    reporter: &mut Reporter,
) -> Type {
    let result = Type::Int(IntWidth::I64);
    let generics = [TYPE_PARAM.to_string()];
    if type_args.is_empty() {
        let example =
            if name == OFFSET_OF { "offset_of<Header>(len)".to_string() } else { format!("{name}<Header>()") };
        reporter.push(Diagnostic::error("PACO-E0316", span, format!("`{name}` needs a type, as in `{example}`")));
        return result;
    }
    let mut substitutions = HashMap::new();
    bind_type_args(name, type_args, &generics, &mut substitutions, span, program, context, reporter);
    let Some(ty) = substitutions.get(TYPE_PARAM).cloned() else { return result };
    boxes::check_sized(&substitutions, name, span, reporter);
    record_call_generics(call, &generics, &substitutions, program);

    let expected = usize::from(name == OFFSET_OF);
    if args.len() != expected {
        let plural = if expected == 1 { "" } else { "s" };
        let message = format!("{name} expects {expected} argument{plural}, found {}", args.len());
        reporter.push(Diagnostic::error("PACO-E0305", span, message));
        for arg in args {
            infer_expr(arg, program, context, reporter);
        }
    } else if let [arg] = args {
        check_field(&ty, arg, span, program, reporter);
    }
    result
}

fn check_field(ty: &Type, arg: &Expr, span: Span, program: &Program, reporter: &mut Reporter) {
    let Expr::Literal(Literal::String(field), field_span) = arg else {
        let message = "`offset_of` takes the name of a field, as in `offset_of<Header>(len)`";
        reporter.push(Diagnostic::error("PACO-E0311", span, message));
        return;
    };
    if matches!(ty, Type::Error) {
        return;
    }
    let fields = if matches!(ty, Type::Struct(..)) { instantiated_struct_fields(ty, program, reporter) } else { None };
    match (ty, fields) {
        (Type::Struct(name, _), Some(fields)) if fields.contains_key(field) => {
            if !field_is_visible(program, name, field) {
                report_private_field(name, field, *field_span, reporter);
            }
        }
        _ => {
            let message = format!("unknown field `{field}` for `{}`", ty.name());
            reporter.push(Diagnostic::error("PACO-E0311", *field_span, message));
        }
    }
}
