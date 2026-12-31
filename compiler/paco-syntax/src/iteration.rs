//! Which iterators hand out items that outlive the next `next` (spec §3,
//! "Iterating with `for`").

use std::collections::{HashMap, HashSet};

use paco_span::Span;

use crate::ast::{
    Attribute, AttributeArg, Expr, FnDecl, GenericParam, Item, Module, Ty, Visit, base_method_name, walk_expr,
};
use crate::generators::GENERATOR;

/// One struct or enum with a `next` method.
struct Iterator<'m> {
    qualified: String,
    plain: &'m str,
    fields: HashMap<&'m str, &'m Ty>,
    /// Its type parameters bounded by `Iter`: whatever they stand for is
    /// detached, since only a detached iterator satisfies the bound.
    driven: HashSet<&'m str>,
    /// What `next` returns has a borrow in it, or a type this can't see into.
    borrowing_item: bool,
    next: &'m FnDecl,
}

/// The types each declared struct or enum stores, by plain name.
pub(crate) type Stored<'m> = HashMap<&'m str, Vec<(&'m [GenericParam], &'m Ty)>>;

/// The iterator types whose items are detached, by plain and qualified name:
/// every borrow in an item comes from a shared borrow the iterator holds, so
/// the item borrows what the iterator borrows and not the iterator itself.
/// Any other iterator is lending: its item is gone once `next` runs again.
///
/// An item with no borrow in its type is detached whatever `next` does. The rest
/// is decided from the body of `next`, erring towards lending. `modules` pairs
/// each module with the qualifier its names have in the caller's tables.
pub fn detached_iterators<'m>(modules: impl IntoIterator<Item = (&'m str, &'m Module)>) -> HashSet<String> {
    let modules: Vec<_> = modules.into_iter().collect();
    let mut stored = Stored::new();
    for (_, module) in &modules {
        collect_stored(module, &mut stored);
    }
    let mut iterators = Vec::new();
    for (qualifier, module) in modules {
        collect(qualifier, module, &stored, &mut iterators);
    }
    // A wrapper is detached when the iterator it drives is, so repeat until
    // no type changes.
    // `Receiver` and `Generator` move each item out.
    let mut detached = HashSet::from(["Receiver", GENERATOR].map(String::from));
    loop {
        let found: Vec<&Iterator> = iterators
            .iter()
            .filter(|iterator| !detached.contains(&iterator.qualified) && is_detached(iterator, &detached))
            .collect();
        if found.is_empty() {
            break;
        }
        for iterator in found {
            detached.insert(iterator.qualified.clone());
            // Two types may share a plain name; it is detached when both are.
            let namesakes = iterators.iter().filter(|other| other.plain == iterator.plain);
            if namesakes.into_iter().all(|other| detached.contains(&other.qualified)) {
                detached.insert(iterator.plain.to_string());
            }
        }
    }
    detached
}

pub(crate) fn collect_stored<'m>(module: &'m Module, stored: &mut Stored<'m>) {
    for item in &module.items {
        match item {
            Item::Struct(decl) => stored
                .entry(&decl.name)
                .or_default()
                .extend(decl.fields.iter().map(|field| (decl.generics.as_slice(), &field.ty))),
            Item::Enum(decl) => {
                let types = decl.variants.iter().flat_map(|variant| variant.fields.types());
                stored.entry(&decl.name).or_default().extend(types.map(|ty| (decl.generics.as_slice(), ty)));
            }
            _ => {}
        }
    }
}

fn collect<'m>(qualifier: &str, module: &'m Module, stored: &Stored<'m>, iterators: &mut Vec<Iterator<'m>>) {
    for item in &module.items {
        let (name, generics, fields, methods) = match item {
            Item::Struct(decl) => (
                &decl.name,
                &decl.generics,
                decl.fields.iter().map(|field| (field.name.as_str(), &field.ty)).collect(),
                &decl.methods,
            ),
            Item::Enum(decl) => (&decl.name, &decl.generics, HashMap::new(), &decl.methods),
            _ => continue,
        };
        let blocks = || {
            module.items.iter().filter_map(|item| match item {
                Item::Methods(block) if type_path(&block.target).is_some_and(|path| path == [name.as_str()]) => {
                    Some(block)
                }
                _ => None,
            })
        };
        let qualified = blocks()
            .filter(|block| block.trait_ref.as_ref().is_some_and(names_iter))
            .flat_map(|block| &block.methods)
            .find(|method| base_method_name(&method.name) == "next");
        let inherent = || methods.iter().chain(blocks().flat_map(|block| &block.methods)).find(|m| m.name == "next");
        if let Some(next) = qualified.or_else(inherent) {
            let qualified = if qualifier.is_empty() { name.clone() } else { format!("{qualifier}::{name}") };
            let bounded = |param: &&GenericParam| param.bounds.iter().any(names_iter);
            iterators.push(Iterator {
                qualified,
                plain: name,
                fields,
                driven: generics.iter().filter(bounded).map(|param| param.name.as_str()).collect(),
                borrowing_item: next
                    .return_ty
                    .as_ref()
                    .is_some_and(|ty| may_borrow(ty, generics, true, stored, &mut HashSet::new())),
                next,
            });
        }
    }
}

/// Whether a value of `ty` may hold a borrow. A type parameter of the iterator
/// doesn't count: its caller chose it, so it can't name a borrow of the iterator.
/// Neither does the `I::Item` of one, unless the bound on `I` says what it is.
/// `own` is whether `params` are the iterator's, and not those of a type it names.
pub(crate) fn may_borrow<'t>(
    ty: &'t Ty,
    params: &[GenericParam],
    own: bool,
    stored: &Stored<'t>,
    seen: &mut HashSet<&'t str>,
) -> bool {
    let (path, args): (&[String], &[Ty]) = match ty {
        Ty::Path(path, _) => (path, &[]),
        Ty::Generic { path, args, .. } => (path, args),
        Ty::Tuple(items, _) => return items.iter().any(|item| may_borrow(item, params, own, stored, seen)),
        Ty::Slice(item, _) => return may_borrow(item, params, own, stored, seen),
        Ty::Array(args, _) => return may_borrow(&args[0], params, own, stored, seen),
        Ty::Const(..) | Ty::DynDim(_) | Ty::Expand(..) | Ty::AssocBinding(..) | Ty::Existential(..) | Ty::Never(_) => {
            return false;
        }
        _ => return true,
    };
    if args.iter().any(|arg| may_borrow(arg, params, own, stored, seen)) {
        return true;
    }
    let Some(name) = path.last() else { return true };
    let is_param = |name: &str| params.iter().any(|param| param.name == name);
    match path {
        [name] if is_param(name) => return false,
        [first, item]
            if own && item == "Item" && params.iter().any(|param| param.name == *first && is_open_iter(param)) =>
        {
            return false;
        }
        // Any other `P::Name`, and `Self::Item`, is a type this can't see.
        [first, _] if first == "Self" || is_param(first) => return true,
        _ => {}
    }
    seen.insert(name)
        && stored
            .get(name.as_str())
            .is_some_and(|types| types.iter().any(|(params, ty)| may_borrow(ty, params, false, stored, seen)))
}

/// Whether a value of `ty` may give a `&mut` to use.
pub(crate) fn holds_mutable_borrow(ty: &Ty, stored: &Stored<'_>) -> bool {
    fn holds<'t>(ty: &'t Ty, stored: &Stored<'t>, seen: &mut HashSet<&'t str>) -> bool {
        match ty {
            Ty::Borrow { mutable, .. } => *mutable,
            Ty::Tuple(items, _) => items.iter().any(|item| holds(item, stored, seen)),
            Ty::Slice(item, _) => holds(item, stored, seen),
            Ty::Fn { .. } | Ty::Dyn { .. } => true,
            Ty::Path(path, _) | Ty::Generic { path, .. } => {
                let args = if let Ty::Generic { args, .. } = ty { args.as_slice() } else { &[] };
                let fields = path.last().and_then(|name| stored.get(name.as_str()).filter(|_| seen.insert(name)));
                args.iter().any(|arg| holds(arg, stored, seen))
                    || fields.is_some_and(|fields| fields.iter().any(|(_, ty)| holds(ty, stored, seen)))
            }
            _ => false,
        }
    }
    holds(ty, stored, &mut HashSet::new())
}

/// Whether `param` is bounded by a plain `Iter`, with no `Item = T`.
fn is_open_iter(param: &GenericParam) -> bool {
    param.bounds.iter().any(names_iter)
        && !param.bounds.iter().any(|bound| matches!(bound, Ty::Generic { .. }) && names_iter(bound))
}

fn is_detached(iterator: &Iterator, detached: &HashSet<String>) -> bool {
    !iterator.borrowing_item || iterator.next.attrs.iter().any(is_detached_builtin) || !lends(iterator, detached)
}

/// `#[builtin(detached)]`: the standard library's word that `next` hands out
/// each element once, which its body cannot show for a `&mut` item.
///
/// Nothing checks that claim, so only the prelude may make it
/// (`detached_claims`).
fn is_detached_builtin(attr: &Attribute) -> bool {
    attr.name == "builtin"
        && matches!(attr.args.first(), Some(AttributeArg::Path(path, _)) if path.len() == 1 && path[0] == "detached")
}

/// Where `module` marks a method `#[builtin(detached)]`.
pub fn detached_claims(module: &Module) -> Vec<Span> {
    let methods = module.items.iter().flat_map(|item| match item {
        Item::Struct(decl) => decl.methods.as_slice(),
        Item::Enum(decl) => decl.methods.as_slice(),
        Item::Methods(block) => block.methods.as_slice(),
        _ => &[],
    });
    methods.flat_map(|method| &method.attrs).filter(|attr| is_detached_builtin(attr)).map(|attr| attr.span).collect()
}

fn lends(iterator: &Iterator, detached: &HashSet<String>) -> bool {
    let mut lending = Lending { fields: &iterator.fields, driven: &iterator.driven, detached, found: false };
    lending.visit_block(&iterator.next.body);
    lending.found
}

/// Looks for an expression that may borrow what the iterator itself owns, or
/// what it reaches through a `&mut`.
struct Lending<'a> {
    fields: &'a HashMap<&'a str, &'a Ty>,
    driven: &'a HashSet<&'a str>,
    detached: &'a HashSet<String>,
    found: bool,
}

impl Lending<'_> {
    /// The declared type of the field of `self` that `place` starts from:
    /// `None` when it starts elsewhere, `Some(None)` for `self` itself.
    fn self_field(&self, place: &Expr) -> Option<Option<&Ty>> {
        match place {
            Expr::Ident(name, _) => (name == "self").then_some(None),
            Expr::Field { base, field, .. } => match self.self_field(base)? {
                None => Some(self.fields.get(field.as_str()).copied()),
                found => Some(found),
            },
            Expr::Index { base, .. } => self.self_field(base),
            Expr::Unary { expr, .. } => self.self_field(expr),
            _ => None,
        }
    }

    /// Whether borrowing `place` borrows the iterator.
    fn borrows_iterator(&self, place: &Expr) -> bool {
        self.self_field(place).is_some_and(|ty| !matches!(ty, Some(Ty::Borrow { mutable: false, .. })))
    }
}

impl Visit for Lending<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Borrow { expr: place, .. } if self.borrows_iterator(place) => self.found = true,
            Expr::Match { scrutinee, .. } if self.borrows_iterator(scrutinee) => self.found = true,
            Expr::MethodCall { receiver, method, .. } if self.borrows_iterator(receiver) => {
                let ty = self.self_field(receiver).flatten();
                let drives_detached = method == "next"
                    && ty.and_then(type_path).is_some_and(|path| {
                        let name = path.join("::");
                        self.driven.contains(name.as_str()) || self.detached.contains(&name)
                    });
                if !drives_detached && !ty.is_some_and(is_primitive) {
                    self.found = true;
                }
            }
            // `self` passed on whole; a field of it is not.
            Expr::Ident(name, _) if name == "self" => self.found = true,
            Expr::Field { base, .. } if matches!(base.as_ref(), Expr::Ident(name, _) if name == "self") => return,
            _ => {}
        }
        walk_expr(self, expr);
    }
}

pub(crate) fn names_iter(ty: &Ty) -> bool {
    type_path(ty).and_then(|path| path.last()).is_some_and(|name| name == "Iter")
}

pub(crate) fn type_path(ty: &Ty) -> Option<&[String]> {
    match ty {
        Ty::Path(path, _) | Ty::Generic { path, .. } => Some(path),
        _ => None,
    }
}

fn is_primitive(ty: &Ty) -> bool {
    const PRIMITIVES: &[&str] =
        &["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f16", "bf16", "f32", "f64", "bool", "char"];
    matches!(type_path(ty), Some([name]) if PRIMITIVES.contains(&name.as_str()))
}
