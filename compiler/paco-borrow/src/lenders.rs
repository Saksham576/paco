//! Which parameters a function's signature says its result may borrow from.
//! A caller keeps those arguments borrowed while it uses the result, and the
//! body can't return a borrow of any other.

use super::{
    BindingState, BorrowOrigin, Diagnostic, FnDecl, LocalId, Owner, OwnershipState, Pat, Program, Reporter, Span, Ty,
    ast, expr_span, ty_may_hold_borrow_or_generic, ty_may_hold_mutable_borrow, ty_reaches, type_name,
};

/// For each parameter, whether the result may hold a borrow it was given.
///
/// A lifetime in the return type names the parameters that carry it. Without
/// one, what a method that borrows `self` returns follows `self` and the
/// parameters that carry the lifetime of `self`, and any other result follows
/// every parameter.
pub(super) fn lenders(params: &[Ty], return_ty: &Ty, is_method: bool, program: &Program) -> Vec<bool> {
    let mut names = Vec::new();
    if written_lifetimes(return_ty, program, &mut names) && !names.is_empty() {
        return params.iter().map(|param| mentions(param, &names)).collect();
    }
    let follows_self = is_method && matches!(params.first(), Some(Ty::Borrow { .. }));
    let self_lifetime: Vec<&str> = match params.first() {
        Some(Ty::Borrow { lifetime: Some(lifetime), .. }) if is_method => vec![lifetime],
        _ => Vec::new(),
    };
    let is_borrow = matches!(return_ty, Ty::Borrow { .. });
    params
        .iter()
        .enumerate()
        .map(|(index, param)| match param {
            // `find(|x| x.done)` returns nothing that its callback holds.
            Ty::Fn { return_ty: given, .. }
                if !given.as_ref().is_some_and(|given| ty_may_hold_borrow_or_generic(given, program))
                    && !ty_reaches(return_ty, program, &|ty| matches!(ty, Ty::Fn { .. })) =>
            {
                false
            }
            _ if !follows_self || index == 0 || mentions(param, &self_lifetime) => true,
            // `fn or(&self, other: &T) -> T` returns what a `T` holds.
            Ty::Borrow { ty, .. } => !is_borrow && owned_parameter(return_ty, ty, program),
            _ => !is_borrow,
        })
        .collect()
}

/// Collects the lifetimes in `ty`. False when `ty` can also hold a borrow
/// whose lifetime is not written.
fn written_lifetimes<'t>(ty: &'t Ty, program: &Program, names: &mut Vec<&'t str>) -> bool {
    match ty {
        Ty::Borrow { lifetime, .. } => {
            names.extend(lifetime.as_deref());
            lifetime.is_some()
        }
        Ty::Generic { path, args, span } => {
            !ty_may_hold_borrow_or_generic(&Ty::Path(path.clone(), *span), program)
                && args.iter().all(|arg| written_lifetimes(arg, program, names))
        }
        Ty::Tuple(items, _) => items.iter().all(|item| written_lifetimes(item, program, names)),
        Ty::Slice(item, _) => written_lifetimes(item, program, names),
        _ => !ty_may_hold_borrow_or_generic(ty, program),
    }
}

/// Whether `ty` spells a borrow, which can take a lifetime.
fn spells_borrow(ty: &Ty) -> bool {
    match ty {
        Ty::Borrow { .. } => true,
        Ty::Generic { args, .. } => args.iter().any(spells_borrow),
        Ty::Tuple(items, _) | Ty::Array(items, _) => items.iter().any(spells_borrow),
        Ty::Slice(item, _) => spells_borrow(item),
        _ => false,
    }
}

fn mentions(ty: &Ty, names: &[&str]) -> bool {
    match ty {
        Ty::Borrow { lifetime, ty, .. } => {
            lifetime.as_deref().is_some_and(|lifetime| names.contains(&lifetime)) || mentions(ty, names)
        }
        Ty::Generic { args, .. } => args.iter().any(|arg| mentions(arg, names)),
        Ty::Tuple(items, _) => items.iter().any(|item| mentions(item, names)),
        Ty::Slice(item, _) => mentions(item, names),
        _ => false,
    }
}

/// Whether `return_ty` holds, and not behind a borrow, a type parameter or
/// `Self` that `param` names too.
fn owned_parameter(return_ty: &Ty, param: &Ty, program: &Program) -> bool {
    match return_ty {
        Ty::Path(path, _) => {
            path.len() == 1 && ty_may_hold_borrow_or_generic(return_ty, program) && names(param, &path[0])
        }
        Ty::Generic { args, .. } => args.iter().any(|arg| owned_parameter(arg, param, program)),
        Ty::Tuple(items, _) => items.iter().any(|item| owned_parameter(item, param, program)),
        Ty::Slice(item, _) => owned_parameter(item, param, program),
        _ => false,
    }
}

fn names(ty: &Ty, parameter: &str) -> bool {
    match ty {
        Ty::Path(path, _) => path.len() == 1 && path[0] == parameter,
        Ty::Generic { args, .. } => args.iter().any(|arg| names(arg, parameter)),
        Ty::Tuple(items, _) => items.iter().any(|item| names(item, parameter)),
        Ty::Slice(ty, _) | Ty::Borrow { ty, .. } => names(ty, parameter),
        _ => false,
    }
}

/// The parameters a function being checked can't return a borrow of.
#[derive(Clone, Debug, Default)]
pub(super) struct Withheld {
    params: Vec<(LocalId, String)>,
    /// What the signature says the result borrows, for the diagnostic.
    lends: String,
    /// The result is a type such as `SplitIter`, which holds a borrow and has
    /// no place for a lifetime.
    unnamed: bool,
}

impl Withheld {
    pub(super) fn of(function: &FnDecl, program: &Program) -> Self {
        let Some(return_ty) = function.return_ty.as_ref().filter(|_| !function.is_iter) else { return Self::default() };
        if !ty_may_hold_borrow_or_generic(return_ty, program) {
            return Self::default();
        }
        let name = |pattern: &Pat| match pattern {
            Pat::Ident(name, _) => Some(name.clone()),
            _ => None,
        };
        let types: Vec<Ty> = function.params.iter().map(|param| param.ty.clone()).collect();
        let lenders = lenders(&types, return_ty, has_self(function), program);
        let mut lends = Vec::new();
        let mut params = Vec::new();
        for (param, lent) in function.params.iter().zip(lenders) {
            let (Some(name), Some(id)) = (name(&param.pattern), program.locals.pat(&param.pattern)) else { continue };
            if lent {
                lends.push(format!("`{name}`"));
            } else {
                params.push((id, name));
            }
        }
        Self { params, lends: lends.join(" and "), unnamed: !spells_borrow(return_ty) }
    }

    fn holds(&self, id: LocalId) -> bool {
        self.params.iter().any(|(param, _)| *param == id)
    }
}

impl Owner {
    /// What the parameter `name` was given, which outlives the call.
    fn given(name: &str) -> Self {
        Self::local(None, name.to_string())
    }

    /// Whether this is what a parameter was given, and not a local.
    pub(super) fn is_given(&self) -> bool {
        self.id.is_none() && !self.is_temporary() && !self.is_env()
    }
}

/// Reports a method of `methods T: Trait` whose result borrows a parameter that
/// the trait doesn't say it does: a caller that knows only the trait would let
/// go of that argument too soon.
pub(super) fn check_trait_method(method: &FnDecl, trait_ref: &Ty, program: &Program, reporter: &mut Reporter) {
    let Some(trait_name) = type_name(trait_ref) else { return };
    let name = ast::base_method_name(&method.name);
    let declared =
        program.traits.get(paco_types::trait_name(&trait_name)).and_then(|methods| methods.get(name)).and_then(
            |declared| Some(lenders(&declared.params, declared.return_ty.as_ref()?, has_self(method), program)),
        );
    let (Some(declared), Some(return_ty)) = (declared, &method.return_ty) else { return };
    if method.is_iter || !ty_may_hold_borrow_or_generic(return_ty, program) {
        return;
    }
    let types: Vec<Ty> = method.params.iter().map(|param| param.ty.clone()).collect();
    let own = lenders(&types, return_ty, has_self(method), program);
    let extra = method.params.iter().zip(own.iter().zip(&declared)).find(|(_, (own, declared))| **own && !**declared);
    let Some((param, _)) = extra else { return };
    let Pat::Ident(param_name, _) = &param.pattern else { return };
    reporter.push(
        Diagnostic::error(
            "PACO-E0603",
            param.span,
            format!("the result of `{name}` borrows `{param_name}`, and `{trait_name}` doesn't say so"),
        )
        .with_note("write the lifetimes that the trait's own declaration has"),
    );
}

pub(super) fn has_self(function: &FnDecl) -> bool {
    function.params.first().is_some_and(|param| matches!(&param.pattern, Pat::Ident(name, _) if name == "self"))
}

/// The origin of a parameter that can't be returned, read as a value. Any other
/// parameter has none: what it borrows is not a local here.
pub(super) fn given_origin(
    binding: &BindingState,
    read_at: Span,
    program: &Program,
    state: &OwnershipState,
) -> Option<BorrowOrigin> {
    if !binding.borrows.is_empty() || !state.withheld.holds(binding.id) {
        return None;
    }
    Some(BorrowOrigin {
        owner: Owner::given(&binding.name),
        mutable: binding.ty.as_ref().is_some_and(|ty| ty_may_hold_mutable_borrow(ty, program)),
        created_at: read_at,
        local_escape: false,
        field_path: None,
    })
}

/// Reports a returned borrow of a parameter that the signature doesn't name.
pub(super) fn check_returned(
    origins: &[BorrowOrigin],
    value: &super::Expr,
    state: &OwnershipState,
    reporter: &mut Reporter,
) {
    let withheld = &state.withheld;
    let returned = withheld.params.iter().find(|(id, name)| {
        origins.iter().any(|origin| origin.owner.id == Some(*id) || origin.owner == Owner::given(name))
    });
    let Some((_, name)) = returned else { return };
    let lends = if withheld.lends.is_empty() { "no parameter" } else { &withheld.lends };
    reporter.push(
        Diagnostic::error(
            "PACO-E0603",
            expr_span(value),
            format!("this returns a borrow of `{name}`, and the signature says the result borrows {lends}"),
        )
        .with_note(if withheld.unnamed && name != "self" {
            format!("write the same lifetime, such as `'a`, on the type of `{name}` and on `self`")
        } else {
            format!("write the same lifetime, such as `'a`, on the type of `{name}` and on the return type")
        }),
    );
}
