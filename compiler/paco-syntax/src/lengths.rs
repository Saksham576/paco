//! Array lengths that name a constant.
//!
//! A length is part of a type, so its value has to be known before any type
//! is: every `const` of the module that a `[T; N]` or a `[value; N]` names is
//! replaced here by its value.

use std::collections::HashMap;

use crate::ast::{self, BinaryOp, ConstDecl, Expr, FnDecl, GenericParam, Item, Literal, Module, MutVisit, Ty, UnaryOp};
use crate::parse::expr_span;

/// Writes the value of each `i64` constant of `module` where an array length
/// names it. A const generic parameter hides a constant of its name. A name
/// left as it was is no integer constant, which the type checker reports.
pub fn resolve(module: &mut Module) {
    let consts: HashMap<String, ConstDecl> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Const(decl) if matches!(&decl.ty, Ty::Path(path, _) if path.as_slice() == ["i64"]) => {
                Some((decl.name.clone(), decl.clone()))
            }
            _ => None,
        })
        .collect();
    if consts.is_empty() {
        return;
    }
    let mut values = Lengths { consts, hidden: Vec::new() };
    for item in &mut module.items {
        values.visit_item_mut(item);
    }
}

/// The value of an integer expression over literals and, through `named`,
/// constants.
pub fn value(expr: &Expr, named: &dyn Fn(&str) -> Option<i64>) -> Option<i64> {
    match expr {
        Expr::Literal(Literal::Int(value), _) => i64::try_from(*value).ok(),
        Expr::Ident(name, _) => named(name),
        Expr::Unary { op: UnaryOp::Neg, expr, .. } => value(expr, named)?.checked_neg(),
        Expr::Binary { op, left, right, .. } => {
            let (left, right) = (value(left, named)?, value(right, named)?);
            match op {
                BinaryOp::Add => left.checked_add(right),
                BinaryOp::Sub => left.checked_sub(right),
                BinaryOp::Mul => left.checked_mul(right),
                BinaryOp::Div => left.checked_div(right),
                BinaryOp::Rem => left.checked_rem(right),
                _ => None,
            }
        }
        _ => None,
    }
}

struct Lengths {
    consts: HashMap<String, ConstDecl>,
    /// The type and const parameters in scope.
    hidden: Vec<String>,
}

impl Lengths {
    fn constant(&self, name: &str, naming: &mut Vec<String>) -> Option<i64> {
        if naming.iter().any(|outer| outer == name) {
            return None;
        }
        naming.push(name.to_string());
        let inner = naming.clone();
        let found = value(&self.consts.get(name)?.value, &|name| self.constant(name, &mut inner.clone()));
        naming.pop();
        found
    }

    fn known(&self, name: &str) -> Option<i64> {
        if self.hidden.iter().any(|hidden| hidden == name) { None } else { self.constant(name, &mut Vec::new()) }
    }

    fn length(&self, len: &mut Ty) {
        struct Names<'l>(&'l Lengths);
        impl MutVisit for Names<'_> {
            fn visit_expr_mut(&mut self, expr: &mut Expr) {
                if let Expr::Ident(name, span) = expr
                    && let Some(value) = self.0.known(name)
                {
                    *expr = Expr::Literal(Literal::Int(value.into()), *span);
                }
                ast::walk_expr_mut(self, expr);
            }
        }
        match len {
            Ty::Path(path, span) if path.len() == 1 => {
                if let Some(value) = self.known(&path[0]) {
                    *len = Ty::Const(Box::new(Expr::Literal(Literal::Int(value.into()), *span)), *span);
                }
            }
            Ty::Const(expr, _) => {
                Names(self).visit_expr_mut(expr);
                // Written out, so that every phase reads one literal.
                if let Some(value) = value(expr, &|_| None) {
                    **expr = Expr::Literal(Literal::Int(value.into()), expr_span(expr));
                }
            }
            _ => {}
        }
    }

    fn within(&mut self, generics: &[GenericParam], visit: impl FnOnce(&mut Self)) {
        let outer = self.hidden.len();
        self.hidden.extend(generics.iter().map(|param| param.name.clone()));
        visit(self);
        self.hidden.truncate(outer);
    }
}

impl MutVisit for Lengths {
    fn visit_item_mut(&mut self, item: &mut Item) {
        let generics = match item {
            Item::Struct(decl) => decl.generics.clone(),
            Item::Enum(decl) => decl.generics.clone(),
            Item::Methods(decl) => decl.generics.clone(),
            Item::Trait(decl) => decl.generics.clone(),
            _ => Vec::new(),
        };
        self.within(&generics, |this| ast::walk_item_mut(this, item));
    }

    fn visit_fn_decl_mut(&mut self, function: &mut FnDecl) {
        let generics = function.generics.clone();
        self.within(&generics, |this| ast::walk_fn_decl_mut(this, function));
    }

    fn visit_ty_mut(&mut self, ty: &mut Ty) {
        if let Ty::Array(args, _) = ty {
            self.length(&mut args[1]);
        }
        ast::walk_ty_mut(self, ty);
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if let Expr::ArrayRepeat { len, .. } = expr {
            self.length(len);
        }
        ast::walk_expr_mut(self, expr);
    }
}
