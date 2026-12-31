//! `Self` in the body of a method, as the type it stands for.

use paco_span::Span;

use crate::ast::{
    Expr, GenericParam, GenericParamKind, Item, Module, MutVisit, Pat, Ty, walk_block_mut, walk_expr_mut,
    walk_item_mut, walk_pat_mut, walk_ty_mut,
};

/// Replaces `Self` in the bodies and constants of each struct, enum and
/// `methods` block. Signatures keep theirs, which decides how a method takes
/// its receiver, and so do the blocks of a trait's default methods, where
/// `Self` is a parameter.
pub fn expand(module: &mut Module) {
    for item in &mut module.items {
        let ty = match item {
            Item::Struct(decl) => declared_type(&decl.name, &decl.generics, decl.span),
            Item::Enum(decl) => declared_type(&decl.name, &decl.generics, decl.span),
            Item::Methods(block) => block.target.clone(),
            _ => continue,
        };
        let (path, args) = match ty {
            Ty::Path(path, _) if path != ["Self"] => (path, None),
            Ty::Generic { path, args, .. } => (path, Some(args)),
            _ => continue,
        };
        let mut expander = Expander { path, args };
        let (methods, consts) = match item {
            Item::Struct(decl) => (&mut decl.methods, &mut decl.consts),
            Item::Enum(decl) => (&mut decl.methods, &mut decl.consts),
            Item::Methods(block) => (&mut block.methods, &mut block.consts),
            _ => unreachable!("the items without a type were skipped"),
        };
        for method in methods {
            walk_block_mut(&mut expander, &mut method.body);
        }
        for constant in consts {
            expander.visit_ty_mut(&mut constant.ty);
            expander.visit_expr_mut(&mut constant.value);
        }
    }
}

fn declared_type(name: &str, generics: &[GenericParam], span: Span) -> Ty {
    let args: Vec<Ty> = generics
        .iter()
        .filter(|param| param.takes_argument())
        .map(|param| match param.kind {
            GenericParamKind::ConstPack(_) => Ty::Expand(param.name.clone(), param.span),
            _ => Ty::Path(vec![param.name.clone()], param.span),
        })
        .collect();
    let path = vec![name.to_string()];
    if args.is_empty() { Ty::Path(path, span) } else { Ty::Generic { path, args, span } }
}

struct Expander {
    path: Vec<String>,
    args: Option<Vec<Ty>>,
}

impl Expander {
    /// The type `Self` or, in a literal, the variant `Self::Name`.
    fn replace(&self, ty: &mut Ty, variant: bool) {
        let Ty::Path(path, span) = ty else { return };
        if path.first().is_none_or(|first| first != "Self") || (path.len() > 1 && !variant) {
            return;
        }
        let path: Vec<String> = self.path.iter().chain(&path[1..]).cloned().collect();
        *ty = match &self.args {
            None => Ty::Path(path, *span),
            Some(args) => Ty::Generic { path, args: args.clone(), span: *span },
        };
    }
}

impl MutVisit for Expander {
    /// A type declared in a body has a `Self` of its own.
    fn visit_item_mut(&mut self, item: &mut Item) {
        if matches!(item, Item::Fn(_) | Item::Const(_)) {
            walk_item_mut(self, item);
        }
    }

    fn visit_ty_mut(&mut self, ty: &mut Ty) {
        self.replace(ty, false);
        walk_ty_mut(self, ty);
    }

    fn visit_pat_mut(&mut self, pattern: &mut Pat) {
        if let Pat::Struct { path, .. } | Pat::Enum { path, .. } = pattern
            && path.first().is_some_and(|first| first == "Self")
        {
            path.splice(..1, self.path.iter().cloned());
        }
        walk_pat_mut(self, pattern);
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if let Expr::StructLiteral { ty, .. } = expr {
            self.replace(ty, true);
        }
        walk_expr_mut(self, expr);
    }
}
