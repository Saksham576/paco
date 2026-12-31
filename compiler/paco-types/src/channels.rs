//! `channel<T>(capacity: n)` with a constant `n` that holds no value
//! (`PACO-E0372`).

use std::collections::HashSet;

use paco_diag::{Diagnostic, Reporter};
use paco_syntax::ast::{Expr, Module, Visit, walk_expr};
use paco_syntax::parse::expr_span;

use super::Program;
use super::repr::{Consts, evaluate, module_consts};

struct Capacities<'a> {
    program: &'a Program,
    consts: Consts<'a>,
    reporter: &'a mut Reporter,
}

impl Capacities<'_> {
    /// Whether `expr` names a local, which may hide a constant.
    fn reads_local(&self, expr: &Expr) -> bool {
        struct Locals<'a>(&'a Program, bool);
        impl Visit for Locals<'_> {
            fn visit_expr(&mut self, expr: &Expr) {
                self.1 |= self.0.locals.expr(expr).is_some();
                walk_expr(self, expr);
            }
        }
        let mut locals = Locals(self.program, false);
        locals.visit_expr(expr);
        locals.1
    }
}

impl Visit for Capacities<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        walk_expr(self, expr);
        let Expr::Call { callee, args, .. } = expr else { return };
        let ([capacity], Expr::Ident(name, _)) = (args.as_slice(), callee.as_ref()) else { return };
        if name != "channel" || self.program.own_functions.contains(name) || self.reads_local(capacity) {
            return;
        }
        if let Some(value) = evaluate(capacity, &self.consts, &mut HashSet::new())
            && value < 1
        {
            let message = format!("the capacity of a channel must be at least 1, found {value}");
            self.reporter.push(Diagnostic::error("PACO-E0372", expr_span(capacity), message));
        }
    }
}

pub(super) fn check_capacities(module: &Module, program: &Program, reporter: &mut Reporter) {
    Capacities { program, consts: module_consts(module), reporter }.visit_module(module);
}
