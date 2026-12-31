//! Whether an `iter fn` gives a `Generator<T>` or a `LendingGenerator<T>`
//! (spec §8, "Generators").

use std::collections::{HashMap, HashSet};

use paco_span::Span;

use crate::ast::{
    Block, Expr, FOR_ITER_METHOD, FnDecl, GenericParam, Item, LetStmt, MatchArm, Module, Pat, Stmt, Ty, UnaryOp,
    VariantFields, Visit, base_method_name, walk_expr,
};
use crate::iteration::{Stored, collect_stored, holds_mutable_borrow, may_borrow, names_iter, type_path};

pub const GENERATOR: &str = "Generator";
/// A generator that yields borrows of what it owns, or of what it reaches
/// through a `&mut`: each item must be gone before the next `next`.
pub const LENDING_GENERATOR: &str = "LendingGenerator";

/// The `iter fn`s that lend their items, by the span of their declaration.
#[derive(Clone, Debug, Default)]
pub struct Lending(HashSet<Span>);

impl Lending {
    pub fn contains(&self, function: &FnDecl) -> bool {
        self.0.contains(&function.span)
    }

    /// The type a call of `function` has: what it declares or, for an
    /// `iter fn`, the generator of that.
    pub fn result_ty(&self, function: &FnDecl) -> Option<Ty> {
        if !function.is_iter {
            return function.return_ty.clone();
        }
        let item = function.return_ty.clone().unwrap_or(Ty::Tuple(Vec::new(), function.span));
        let name = if self.contains(function) { LENDING_GENERATOR } else { GENERATOR };
        Some(Ty::Generic { path: vec![name.to_string()], args: vec![item], span: function.span })
    }
}

/// Finds the lending `iter fn`s of `modules`. `detached` has the iterator types
/// of the same modules whose items outlive the next `next`
/// (`iteration::detached_iterators`).
///
/// What a body yields is followed through its locals. Where that can't show
/// that a borrow comes from outside the generator, the generator is lending.
pub fn lending_generators<'m>(modules: impl IntoIterator<Item = &'m Module>, detached: &HashSet<String>) -> Lending {
    let mut declared = Declared::default();
    for module in modules {
        collect_stored(module, &mut declared.stored);
        declared.collect(module);
    }
    let mut lending = Lending::default();
    let undecided: Vec<&Callee> = declared.callees().filter(|callee| callee.may_yield_borrow(&declared)).collect();
    // A generator may pass on the items of another, or of itself: all are
    // detached until one is found to lend.
    loop {
        let before = lending.0.len();
        for callee in &undecided {
            let span = callee.function.span;
            if !lending.0.contains(&span) && Body::lends(callee, &declared, detached, &lending) {
                lending.0.insert(span);
            }
        }
        if lending.0.len() == before {
            return lending;
        }
    }
}

/// A function, or a method with the type it is declared on.
struct Callee<'m> {
    function: &'m FnDecl,
    owner: Option<&'m str>,
    owner_params: &'m [GenericParam],
}

impl Callee<'_> {
    fn params(&self) -> Vec<GenericParam> {
        self.owner_params.iter().chain(&self.function.generics).cloned().collect()
    }

    fn may_yield_borrow(&self, declared: &Declared<'_>) -> bool {
        let borrows = |ty| may_borrow(ty, &self.params(), true, &declared.stored, &mut HashSet::new());
        self.function.is_iter && self.function.return_ty.as_ref().is_some_and(borrows)
    }

    fn takes_receiver_by_value(&self) -> bool {
        self.function.params.first().is_some_and(|param| !matches!(param.ty, Ty::Borrow { .. }))
    }
}

/// The type parameters of a declaration, and the types of its fields by name
/// or, for a variant's, by `Variant.index` or `Variant.name`.
type Fields<'m> = (&'m [GenericParam], HashMap<String, &'m Ty>);

#[derive(Default)]
struct Declared<'m> {
    stored: Stored<'m>,
    fields: HashMap<&'m str, Fields<'m>>,
    functions: HashMap<&'m str, Vec<Callee<'m>>>,
    methods: HashMap<&'m str, Vec<Callee<'m>>>,
    trait_methods: HashSet<&'m str>,
}

impl<'m> Declared<'m> {
    fn callees(&self) -> impl Iterator<Item = &Callee<'m>> {
        self.functions.values().chain(self.methods.values()).flatten()
    }

    fn collect(&mut self, module: &'m Module) {
        for item in &module.items {
            let (owner, owner_params, methods) = match item {
                Item::Fn(function) => {
                    let callee = Callee { function, owner: None, owner_params: &[] };
                    self.functions.entry(&function.name).or_default().push(callee);
                    continue;
                }
                Item::Struct(decl) => {
                    let fields = decl.fields.iter().map(|field| (field.name.clone(), &field.ty)).collect();
                    self.fields.insert(&decl.name, (&decl.generics, fields));
                    (Some(decl.name.as_str()), decl.generics.as_slice(), decl.methods.as_slice())
                }
                Item::Enum(decl) => {
                    let mut fields = HashMap::new();
                    for variant in &decl.variants {
                        let names = match &variant.fields {
                            VariantFields::Struct(named) => named.iter().map(|field| field.name.clone()).collect(),
                            other => (0..other.types().len()).map(|index| index.to_string()).collect::<Vec<_>>(),
                        };
                        let types = variant.fields.types();
                        fields.extend(
                            names.into_iter().zip(types).map(|(name, ty)| (format!("{}.{name}", variant.name), ty)),
                        );
                    }
                    self.fields.insert(&decl.name, (&decl.generics, fields));
                    (Some(decl.name.as_str()), decl.generics.as_slice(), decl.methods.as_slice())
                }
                Item::Methods(block) => (type_name(&block.target), block.generics.as_slice(), block.methods.as_slice()),
                Item::Trait(decl) => {
                    self.trait_methods.extend(decl.methods.iter().map(|method| method.name.as_str()));
                    continue;
                }
                Item::Use(_) | Item::Const(_) | Item::Extern(_) => continue,
            };
            for function in methods {
                let callee = Callee { function, owner, owner_params };
                self.methods.entry(base_method_name(&function.name)).or_default().push(callee);
            }
        }
    }

    /// The declarations that `method` may name on a value of type `ty`: all of
    /// that name when the type isn't known, or has none, and none when a trait
    /// may have it.
    fn methods_of(&self, method: &str, ty: Option<&Ty>) -> Vec<&Callee<'m>> {
        let named = self.methods.get(method).map(Vec::as_slice).unwrap_or_default();
        let owner = ty.and_then(type_name);
        let own: Vec<_> = named.iter().filter(|callee| owner.is_some() && callee.owner == owner).collect();
        if own.is_empty() && !self.trait_methods.contains(method) { named.iter().collect() } else { own }
    }

    /// The type of the field or variant field `name` of a `ty`.
    fn field(&self, ty: &Ty, name: &str) -> Option<Ty> {
        let args = type_args(ty);
        match (type_name(ty)?, name) {
            ("Option", "Some.0") | ("Result", "Ok.0") => return args.first().cloned(),
            ("Result", "Err.0") => return args.get(1).cloned(),
            _ => {}
        }
        let (params, fields) = self.fields.get(type_name(ty)?)?;
        Some(cleaned(fields.get(name)?, &arguments(params, args)))
    }
}

/// What is known of a value in the body.
#[derive(Clone, Debug, Default, PartialEq)]
struct Value {
    /// It may hold a borrow of the generator's own storage, or one that the
    /// use of a `&mut` the generator was given can end.
    lends: bool,
    /// `None`, or `_` inside, for what the declarations alone don't say.
    ty: Option<Ty>,
}

impl Value {
    fn of(lends: bool) -> Self {
        Self { lends, ty: None }
    }

    /// A place reached through this value is not in the generator.
    fn is_shared_borrow(&self) -> bool {
        matches!(self.ty, Some(Ty::Borrow { mutable: false, .. }))
    }

    fn join(&mut self, other: Value) {
        self.lends |= other.lends;
        if self.ty != other.ty {
            self.ty = None;
        }
    }
}

struct Body<'a, 'm> {
    declared: &'a Declared<'m>,
    detached: &'a HashSet<String>,
    lending: &'a Lending,
    params: Vec<GenericParam>,
    /// By name: what is said of a local holds for all that share its name.
    locals: HashMap<String, Value>,
    changed: bool,
    yields_own: bool,
}

impl<'a, 'm> Body<'a, 'm> {
    fn lends(
        generator: &Callee<'_>,
        declared: &'a Declared<'m>,
        detached: &'a HashSet<String>,
        lending: &'a Lending,
    ) -> bool {
        let mut body = Self {
            declared,
            detached,
            lending,
            params: generator.params(),
            locals: HashMap::new(),
            changed: false,
            yields_own: false,
        };
        let owner = generator.owner.map(|name| {
            let args = generator.owner_params.iter().map(|param| Ty::Path(vec![param.name.clone()], no_span()));
            ("Self", Ty::Generic { path: vec![name.to_string()], args: args.collect(), span: no_span() })
        });
        let owner = HashMap::from_iter(owner);
        for param in &generator.function.params {
            let ty = cleaned(&param.ty, &owner);
            let lends = holds_mutable_borrow(&ty, &declared.stored);
            body.bind(&param.pattern, &Value { lends, ty: Some(ty) });
        }
        loop {
            body.changed = false;
            body.block(&generator.function.body);
            if body.yields_own || !body.changed {
                return body.yields_own;
            }
        }
    }

    /// Gives the local `name` one more value it may have.
    fn set(&mut self, name: &str, value: Value) {
        let mut joined = value.clone();
        if let Some(known) = self.locals.get(name) {
            joined = known.clone();
            joined.join(value);
            self.changed |= joined != *known;
        } else {
            self.changed = true;
        }
        self.locals.insert(name.to_string(), joined);
    }

    fn bind(&mut self, pattern: &Pat, value: &Value) {
        let field = |name: String| {
            let ty = value.ty.as_ref()?;
            let field = self.declared.field(behind_borrow(ty), &name)?;
            // A pattern on a `&T` borrows what it names.
            Some(if let Ty::Borrow { mutable, .. } = ty { borrow_of(*mutable, field) } else { field })
        };
        let parts: Vec<(&Pat, Option<Ty>)> = match pattern {
            Pat::Ident(name, _) => return self.set(name, value.clone()),
            Pat::Binding { name, pattern, .. } => {
                self.set(name, value.clone());
                return self.bind(pattern, value);
            }
            Pat::Or(patterns, _) => return patterns.iter().for_each(|pattern| self.bind(pattern, value)),
            Pat::Tuple(items, _) => {
                let types = match &value.ty {
                    Some(Ty::Tuple(types, _)) => types.as_slice(),
                    _ => &[],
                };
                items.iter().enumerate().map(|(index, item)| (item, types.get(index).cloned())).collect()
            }
            Pat::Enum { path, fields, .. } => {
                let variant = path.last().map(String::as_str).unwrap_or_default();
                let numbered = fields.iter().enumerate();
                numbered.map(|(index, part)| (part, field(format!("{variant}.{index}")))).collect()
            }
            Pat::Struct { path, fields, .. } => {
                let variant = path.last().map(String::as_str).unwrap_or_default();
                let named = |name: &String| field(name.clone()).or_else(|| field(format!("{variant}.{name}")));
                fields.iter().map(|(name, part)| (part, named(name))).collect()
            }
            Pat::Reference { pattern, .. } => {
                let ty = value.ty.as_ref().map(|ty| behind_borrow(ty).clone());
                return self.bind(pattern, &Value { lends: value.lends, ty });
            }
            Pat::Wildcard(_) | Pat::Literal(..) | Pat::Range { .. } | Pat::Splice(..) => return,
        };
        for (part, ty) in parts {
            self.bind(part, &Value { lends: value.lends, ty });
        }
    }

    fn block(&mut self, block: &Block) -> Value {
        for statement in &block.stmts {
            match statement {
                Stmt::Let(LetStmt { pattern, ty, value: Some(value), .. }) => {
                    let mut value = self.value(value);
                    if let Some(ty) = ty {
                        value.ty = Some(cleaned(ty, &HashMap::new()));
                    }
                    self.bind(pattern, &value);
                }
                Stmt::Expr(expr) => {
                    self.value(expr);
                }
                Stmt::Let(_) | Stmt::Item(_) => {}
            }
        }
        block.tail.as_ref().map(|tail| self.value(tail)).unwrap_or_default()
    }

    /// Whether any of `parts` lends.
    fn any<'e>(&mut self, parts: impl IntoIterator<Item = &'e Expr>) -> bool {
        parts.into_iter().fold(false, |lends, part| self.value(part).lends | lends)
    }

    /// Whether a borrow of `place` lends what is the generator's.
    fn place_lends(&mut self, place: &Expr) -> bool {
        match place {
            Expr::Field { base, .. }
            | Expr::Index { base, .. }
            | Expr::Unary { op: UnaryOp::Deref, expr: base, .. } => {
                let through = self.value(base);
                if through.is_shared_borrow() { through.lends } else { self.place_lends(base) }
            }
            _ => true,
        }
    }

    fn value(&mut self, expr: &Expr) -> Value {
        let mut value = self.value_of(expr);
        let borrows = |ty| may_borrow(ty, &self.params, true, &self.declared.stored, &mut HashSet::new());
        value.lends &= value.ty.as_ref().is_none_or(borrows);
        value
    }

    fn assign(&mut self, target: &Expr, value: &Expr) -> Value {
        let value = self.value(value);
        if let Expr::Ident(name, _) = target {
            self.set(name, value);
        } else {
            self.value(target);
            self.store_in(target, value.lends);
        }
        Value::default()
    }

    fn value_of(&mut self, expr: &Expr) -> Value {
        match expr {
            Expr::Ident(name, _) => self.locals.get(name).cloned().unwrap_or_default(),
            Expr::Borrow { mutable, expr, .. } => {
                let ty = self.value(expr).ty.unwrap_or_else(unknown);
                Value { lends: self.place_lends(expr), ty: Some(borrow_of(*mutable, ty)) }
            }
            Expr::Unary { op: UnaryOp::Deref, expr, .. } => {
                let value = self.value(expr);
                Value { lends: value.lends, ty: value.ty.map(|ty| behind_borrow(&ty).clone()) }
            }
            Expr::Field { base, field, .. } => {
                let base = self.value(base);
                let ty = base.ty.as_ref().and_then(|ty| self.declared.field(behind_borrow(ty), field));
                Value { lends: base.lends, ty }
            }
            Expr::Index { base, index, .. } => {
                self.any(index);
                let base = self.value(base);
                let ty = base.ty.as_ref().and_then(|ty| match behind_borrow(ty) {
                    Ty::Slice(item, _) => Some(item.as_ref().clone()),
                    ty if type_name(ty) == Some("Vec") => type_args(ty).first().cloned(),
                    _ => None,
                });
                Value { lends: base.lends, ty }
            }
            Expr::Block(block) | Expr::Unsafe(block, _) => self.block(block),
            Expr::If { condition, then_branch, else_branch, .. } => {
                self.value(condition);
                let mut value = self.block(then_branch);
                if let Some(other) = else_branch {
                    let other = self.value(other);
                    value.join(other);
                }
                value
            }
            Expr::Match { scrutinee, arms, .. } => self.matched(scrutinee, arms),
            Expr::Loop { body, .. } => {
                self.block(body);
                // What a `break` gives isn't followed.
                Value::of(true)
            }
            Expr::While { condition, body, .. } => {
                self.value(condition);
                self.block(body);
                Value::default()
            }
            Expr::Assign { target, value, .. } => self.assign(target, value),
            Expr::Yield(item, _) => {
                self.yields_own |= self.value(item).lends;
                Value::default()
            }
            Expr::Call { callee, args, .. } => self.call(callee, args),
            Expr::AssociatedCall { ty, function, args, .. } => {
                let lends = self.args_lend(args);
                let ty = cleaned(ty, &HashMap::new());
                let callees = self.declared.methods_of(function, Some(&ty));
                Value { lends, ty: self.returned(&callees, Some(&ty)) }
            }
            Expr::MethodCall { receiver, method, args, .. } => self.method_call(receiver, method, args),
            Expr::StructLiteral { ty, fields, .. } => {
                let lends = self.any(fields.iter().map(|(_, value)| value));
                Value { lends, ty: Some(cleaned(ty, &HashMap::new())) }
            }
            Expr::Tuple(items, _) => {
                let items: Vec<Value> = items.iter().map(|item| self.value(item)).collect();
                let lends = items.iter().any(|item| item.lends);
                let types = items.into_iter().map(|item| item.ty.unwrap_or_else(unknown)).collect();
                Value { lends, ty: Some(Ty::Tuple(types, no_span())) }
            }
            Expr::Array(items, _) => Value::of(self.any(items)),
            Expr::ArrayRepeat { value, .. } => Value::of(self.value(value).lends),
            Expr::Binary { left, right, .. } => Value::of(self.any([left.as_ref(), right.as_ref()])),
            Expr::Unary { expr, .. } => Value::of(self.value(expr).lends),
            Expr::Try { expr, .. } => {
                let value = self.value(expr);
                Value { lends: value.lends, ty: value.ty.as_ref().and_then(|ty| type_args(ty).first().cloned()) }
            }
            Expr::Cast { expr, ty, .. } => {
                Value { lends: self.value(expr).lends, ty: Some(cleaned(ty, &HashMap::new())) }
            }
            Expr::Return(value, _) | Expr::Break(value, _) => {
                self.any(value.as_deref());
                Value::default()
            }
            Expr::Literal(..) | Expr::Continue(_) => Value::default(),
            Expr::Closure { is_move, body, .. } => {
                let mut captured = Captured { locals: &self.locals, is_move: *is_move, lends: false };
                captured.visit_expr(body);
                Value::of(captured.lends)
            }
            // Nothing is followed into these.
            Expr::Select { .. } | Expr::Spawn { .. } | Expr::Comptime { .. } | Expr::Quote(..) | Expr::Splice(..) => {
                let mut yields = Yields(false);
                yields.visit_expr(expr);
                self.yields_own |= yields.0;
                Value::of(true)
            }
        }
    }

    fn matched(&mut self, scrutinee: &Expr, arms: &[MatchArm]) -> Value {
        let value = self.value(scrutinee);
        let mut result: Option<Value> = None;
        for arm in arms {
            self.bind(&arm.pattern, &value);
            self.any(&arm.guard);
            let arm = self.value(&arm.body);
            match &mut result {
                Some(result) => result.join(arm),
                None => result = Some(arm),
            }
        }
        result.unwrap_or_default()
    }

    /// Puts something in a part of the local that `place` starts from.
    fn store_in(&mut self, place: &Expr, lends: bool) {
        match place {
            Expr::Ident(name, _) if lends => {
                if let Some(local) = self.locals.get_mut(name) {
                    self.changed |= !local.lends;
                    local.lends = true;
                }
            }
            Expr::Field { base, .. }
            | Expr::Index { base, .. }
            | Expr::Unary { expr: base, .. }
            | Expr::Borrow { expr: base, .. } => self.store_in(base, lends),
            _ => {}
        }
    }

    /// Whether any of `args` lends. The call may also store one in another
    /// that it gets by `&mut`.
    fn args_lend(&mut self, args: &[Expr]) -> bool {
        let values: Vec<Value> = args.iter().map(|arg| self.value(arg)).collect();
        for (index, (arg, value)) in args.iter().zip(&values).enumerate() {
            let others = values.iter().enumerate().any(|(other, value)| other != index && value.lends);
            if others && !value.is_shared_borrow() {
                self.store_in(arg, true);
            }
        }
        values.iter().any(|value| value.lends)
    }

    fn call(&mut self, callee: &Expr, args: &[Expr]) -> Value {
        let lends = self.args_lend(args);
        let name = match callee {
            Expr::Ident(name, _) if !self.locals.contains_key(name) => name,
            callee => return Value::of(self.value(callee).lends | lends),
        };
        let plain = name.rsplit("::").next().unwrap_or(name);
        let callees: Vec<&Callee> = self.declared.functions.get(plain).into_iter().flatten().collect();
        Value { lends, ty: self.returned(&callees, None) }
    }

    fn method_call(&mut self, receiver: &Expr, method: &str, args: &[Expr]) -> Value {
        let value = self.value(receiver);
        let mut lends = self.args_lend(args);
        if lends && !value.is_shared_borrow() {
            self.store_in(receiver, true);
        }
        let method = match (method, &value.ty) {
            (FOR_ITER_METHOD, Some(ty)) if self.is_iterator(ty) => return value,
            (FOR_ITER_METHOD, Some(Ty::Borrow { mutable: false, .. })) => "iter",
            (FOR_ITER_METHOD, Some(Ty::Borrow { mutable: true, .. })) => "iter_mut",
            (FOR_ITER_METHOD, Some(_)) => "into_iter",
            // It may be an iterator that lends.
            (FOR_ITER_METHOD, None) => return Value::of(value.lends),
            (method, _) => method,
        };
        let inner = value.ty.as_ref().map(behind_borrow);
        let callees = self.declared.methods_of(method, inner);
        let moves = !callees.is_empty() && callees.iter().all(|callee| callee.takes_receiver_by_value());
        let drives_detached = method == "next" && inner.is_some_and(|ty| self.is_detached(ty));
        let ty = match inner {
            Some(ty) if method == "next" && is_builtin_iterator(ty) => {
                let item = type_args(ty).to_vec();
                Some(Ty::Generic { path: vec!["Option".to_string()], args: item, span: no_span() })
            }
            // What a type parameter's `next` gives is not known, nor what a
            // built-in method does.
            _ if method == "clone" => inner.cloned(),
            inner => self.returned(&callees, inner),
        };
        lends |= value.lends;
        if !(drives_detached || moves || method == "clone" || value.is_shared_borrow()) {
            lends |= self.place_lends(receiver);
        }
        // `next` of a lending iterator lends what the iterator holds, even
        // when it is reached through a `&`.
        if method == "next" && !drives_detached {
            lends = true;
        }
        Value { lends, ty }
    }

    /// What `callees` return, if they agree. `owner` is the type of the
    /// receiver, or the one that an associated call names.
    fn returned(&self, callees: &[&Callee<'_>], owner: Option<&Ty>) -> Option<Ty> {
        let mut types = callees.iter().map(|callee| {
            let returned = self.lending.result_ty(callee.function)?;
            let args = owner.filter(|ty| type_name(ty) == callee.owner).map(type_args).unwrap_or_default();
            let mut known = arguments(callee.owner_params, args);
            known.extend(arguments(&callee.function.generics, &[]));
            known.insert("Self", owner.cloned().unwrap_or_else(unknown));
            Some(cleaned(&returned, &known))
        });
        let first = types.next()??;
        types.all(|ty| ty.as_ref() == Some(&first)).then_some(first)
    }

    fn is_iterator(&self, ty: &Ty) -> bool {
        let ty = behind_borrow(ty);
        let owner = type_name(ty);
        let has_next = || self.declared.methods.get("next").is_some_and(|all| all.iter().any(|m| m.owner == owner));
        self.is_detached(ty) || is_builtin_iterator(ty) || (owner.is_some() && has_next())
    }

    fn is_detached(&self, ty: &Ty) -> bool {
        let Some(name) = type_name(ty) else { return false };
        let bounded = |param: &GenericParam| param.name == name && param.bounds.iter().any(names_iter);
        self.detached.contains(name) || self.params.iter().any(bounded)
    }
}

/// Looks for a `yield`.
struct Yields(bool);

impl Visit for Yields {
    fn visit_expr(&mut self, expr: &Expr) {
        self.0 |= matches!(expr, Expr::Yield(..));
        walk_expr(self, expr);
    }
}

/// Looks for what a closure takes from the body.
struct Captured<'a> {
    locals: &'a HashMap<String, Value>,
    is_move: bool,
    lends: bool,
}

impl Visit for Captured<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Ident(name, _) = expr
            && let Some(value) = self.locals.get(name)
        {
            self.lends |= !self.is_move || value.lends;
        }
        walk_expr(self, expr);
    }
}

fn is_builtin_iterator(ty: &Ty) -> bool {
    type_name(ty).is_some_and(|name| matches!(name, GENERATOR | LENDING_GENERATOR | "Receiver"))
}

fn no_span() -> Span {
    Span::new_root(0, 0)
}

fn unknown() -> Ty {
    Ty::Infer(no_span())
}

fn borrow_of(mutable: bool, ty: Ty) -> Ty {
    Ty::Borrow { mutable, lifetime: None, ty: Box::new(ty), span: no_span() }
}

fn behind_borrow(ty: &Ty) -> &Ty {
    if let Ty::Borrow { ty, .. } = ty { behind_borrow(ty) } else { ty }
}

fn type_name(ty: &Ty) -> Option<&str> {
    type_path(ty)?.last().map(String::as_str)
}

fn type_args(ty: &Ty) -> &[Ty] {
    if let Ty::Generic { args, .. } = ty { args } else { &[] }
}

/// What each of `params` stands for: its argument in `args`, or unknown.
fn arguments<'m>(params: &'m [GenericParam], args: &[Ty]) -> HashMap<&'m str, Ty> {
    let args = |index| if args.len() == params.len() { Some(&args[index]) } else { None };
    let params = params.iter().enumerate();
    params.map(|(index, param)| (param.name.as_str(), args(index).cloned().unwrap_or_else(unknown))).collect()
}

/// `ty` with the parameters in `known` replaced, and without what makes two
/// spellings of one type differ.
fn cleaned(ty: &Ty, known: &HashMap<&str, Ty>) -> Ty {
    let all = |types: &[Ty]| types.iter().map(|ty| cleaned(ty, known)).collect();
    match ty {
        Ty::Path(path, _) => match path.as_slice() {
            [name] if known.contains_key(name.as_str()) => known[name.as_str()].clone(),
            [first, _] if known.contains_key(first.as_str()) => unknown(),
            _ => Ty::Path(path.clone(), no_span()),
        },
        Ty::Generic { path, args, .. } => Ty::Generic { path: path.clone(), args: all(args), span: no_span() },
        Ty::Tuple(items, _) => Ty::Tuple(all(items), no_span()),
        Ty::Slice(item, _) => Ty::Slice(Box::new(cleaned(item, known)), no_span()),
        Ty::Borrow { mutable, ty, .. } => borrow_of(*mutable, cleaned(ty, known)),
        _ => unknown(),
    }
}
