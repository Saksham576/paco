//! Keeps the types of different modules apart when they share a name.
//!
//! Every pass after parsing tells types apart by name, and a type reaches
//! other modules under its plain name as well as its qualified one. So the
//! name of a type must be unique in the program: when two modules declare
//! `Op`, all but one of the declarations, and everything that refers to them,
//! are renamed to `Op$module` before the program is checked. `$` is in no
//! source identifier, and nobody sees the longer name: `Reporter::write_names`
//! and `paco_syntax::ast::written_name` put the written one back.

use std::collections::{HashMap, HashSet};

use paco_resolve::Locals;
use paco_syntax::ast::{
    Attribute, AttributeArg, Expr, FOR_CURSOR_PREFIX, FnDecl, GenericParam, Item, Module, MutVisit, Pat,
    RANGE_INCLUSIVE_TYPE, RANGE_TYPE, Ty, UNIQUE_NAME_MARKER, walk_expr_mut, walk_fn_decl_mut, walk_item_mut,
    walk_pat_mut, walk_ty_mut,
};

use super::DiscoveredFile;

/// A module's types whose names changed: the written name to the unique one.
type Renames = HashMap<String, String>;

/// Makes the name of every struct and enum of the program unique, and returns
/// each new name with the one it stands for. The prelude keeps its names, and
/// so does the first module of the standard library to declare one, since the
/// compiler knows some of them; then the entry module.
pub(crate) fn make_unique(
    entry: &mut Module,
    discovered: &mut [DiscoveredFile],
    prelude: Option<&Module>,
) -> Vec<(String, String)> {
    let mut taken: HashSet<String> = HashSet::new();
    let of_prelude: HashSet<String> = prelude.map_or_else(HashSet::new, |prelude| {
        declared_types(prelude).cloned().chain(paco_types::builtin_types().map(str::to_string)).collect()
    });
    let mut order: Vec<usize> = (0..=discovered.len()).collect();
    order.sort_by_key(|&index| match index.checked_sub(1).map(|file| &discovered[file]) {
        Some(file) if file.is_std => 0,
        None => 1,
        Some(_) => 2,
    });
    let traits: Vec<HashSet<String>> =
        std::iter::once(&*entry).chain(discovered.iter().map(|file| &file.module)).map(declared_traits).collect();
    let is_trait_elsewhere = |name: &str, module: usize| {
        traits.iter().enumerate().any(|(index, names)| index != module && names.contains(name))
    };
    let mut entry_renames = Renames::new();
    let mut file_renames = vec![Renames::new(); discovered.len()];
    let mut written = Vec::new();
    for index in order {
        let (module, qualifier, renames) = match index.checked_sub(1) {
            None => (&*entry, "", &mut entry_renames),
            Some(file) if discovered[file].qualifier == "core" => continue,
            Some(file) => (&discovered[file].module, discovered[file].qualifier.as_str(), &mut file_renames[file]),
        };
        let is_std = index.checked_sub(1).is_some_and(|file| discovered[file].is_std);
        for name in declared_types(module) {
            let shadows_prelude = !is_std && of_prelude.contains(name) && !restates_prelude(module, name);
            if renames.contains_key(name)
                || !shadows_prelude && !is_trait_elsewhere(name, index) && taken.insert(name.clone())
            {
                continue;
            }
            // `written_name` hides a word after the marker, and a dependency's
            // name may hold a `-`.
            let suffix = qualifier.replace(|c: char| !c.is_alphanumeric(), "_");
            let mut unique = format!("{name}{UNIQUE_NAME_MARKER}{suffix}");
            while !taken.insert(unique.clone()) {
                unique.push('_');
            }
            written.push((unique.clone(), name.clone()));
            renames.insert(name.clone(), unique);
        }
    }
    if written.is_empty() {
        return written;
    }
    let by_module: Vec<(String, Renames)> =
        discovered.iter().map(|file| file.qualifier.clone()).zip(file_renames.iter().cloned()).collect();
    rename(entry, entry_renames, &by_module);
    for (file, own) in discovered.iter_mut().zip(file_renames) {
        rename(&mut file.module, own, &by_module);
    }
    // A name that begins another one is put back after it.
    written.sort_by_key(|(unique, _)| std::cmp::Reverse(unique.len()));
    written
}

fn declared_types(module: &Module) -> impl Iterator<Item = &String> {
    module.items.iter().filter_map(|item| match item {
        Item::Struct(decl) => Some(&decl.name),
        Item::Enum(decl) => Some(&decl.name),
        _ => None,
    })
}

/// Whether `module` declares the prelude's `Option` or `Result` over again, as
/// the resolver lets it: the variants are then the prelude's, which `?`, `for`
/// and `join` use.
fn restates_prelude(module: &Module, name: &str) -> bool {
    let variant = match name {
        "Option" => "Some",
        "Result" => "Ok",
        _ => return false,
    };
    module.items.iter().any(|item| {
        matches!(item, Item::Enum(decl)
            if decl.name == name && decl.variants.iter().any(|own| own.name == variant))
    })
}

fn declared_traits(module: &Module) -> HashSet<String> {
    let traits = module.items.iter().filter_map(|item| match item {
        Item::Trait(decl) => Some(decl.name.clone()),
        _ => None,
    });
    traits.collect()
}

fn rename(module: &mut Module, own: Renames, by_module: &[(String, Renames)]) {
    let mut imported = HashMap::new();
    for item in &module.items {
        let Item::Use(decl) = item else { continue };
        let target = decl.path.last().expect("use path is never empty");
        if let Some((_, renames)) = by_module.iter().find(|(qualifier, _)| qualifier == target)
            && !renames.is_empty()
        {
            imported.insert(target.clone(), renames.clone());
        }
    }
    if own.is_empty() && imported.is_empty() {
        return;
    }
    let values = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(function) => Some(function.name.clone()),
            Item::Const(constant) => Some(constant.name.clone()),
            _ => None,
        })
        .collect();
    let locals = paco_resolve::resolve_locals([&*module]);
    let mut renamer = Renamer { own, imported, values, locals, generics: Vec::new() };
    for item in &mut module.items {
        match item {
            Item::Struct(decl) => renamer.name(&mut decl.name),
            Item::Enum(decl) => renamer.name(&mut decl.name),
            _ => {}
        }
        renamer.visit_item_mut(item);
    }
}

struct Renamer {
    own: Renames,
    /// The renamed types of each import, by the name the import is bound to.
    imported: HashMap<String, Renames>,
    /// The module's functions and constants: an expression that is only a name
    /// means one of these, or a local, before it means a type.
    values: HashSet<String>,
    locals: Locals,
    /// The generic parameters in scope, which hide a type of the same name.
    generics: Vec<String>,
}

impl Renamer {
    fn name(&self, name: &mut String) {
        if let Some(unique) = self.own.get(name) {
            name.clone_from(unique);
        }
    }

    /// Renames the type a path starts with: `Op`, `Op::Add`, `module::Op` or
    /// `module::Op::Add`.
    fn path(&self, path: &mut [String]) {
        match path {
            [name, ..] if self.own.contains_key(name) && !self.generics.contains(name) => self.name(name),
            [module, name, ..] => {
                if let Some(unique) = self.imported.get(module).and_then(|renames| renames.get(name)) {
                    name.clone_from(unique);
                }
            }
            _ => {}
        }
    }

    fn attrs(&self, attrs: &mut [Attribute]) {
        for arg in attrs.iter_mut().filter(|attr| attr.name == "derivative").flat_map(|attr| &mut attr.args) {
            if let AttributeArg::Path(path, _) | AttributeArg::Assign(_, path, _) = arg {
                self.path(path);
            }
        }
    }

    fn with_generics(&mut self, generics: &[GenericParam], visit: impl FnOnce(&mut Self)) {
        let outer = self.generics.len();
        self.generics.extend(generics.iter().map(|param| param.name.clone()));
        visit(self);
        self.generics.truncate(outer);
    }
}

fn is_range_type(name: &str) -> bool {
    name == RANGE_TYPE || name == RANGE_INCLUSIVE_TYPE
}

/// Whether `scrutinee` is the call to `next` that a `for` loop matches on.
fn is_for_step(scrutinee: &Expr) -> bool {
    matches!(scrutinee, Expr::MethodCall { receiver, .. }
        if matches!(receiver.as_ref(), Expr::Ident(name, _) if name.starts_with(FOR_CURSOR_PREFIX)))
}

impl MutVisit for Renamer {
    fn visit_item_mut(&mut self, item: &mut Item) {
        let generics = match item {
            Item::Struct(decl) => decl.generics.clone(),
            Item::Enum(decl) => decl.generics.clone(),
            Item::Trait(decl) => decl.generics.clone(),
            Item::Methods(block) => block.generics.clone(),
            Item::Fn(_) | Item::Use(_) | Item::Const(_) | Item::Extern(_) => Vec::new(),
        };
        self.with_generics(&generics, |this| walk_item_mut(this, item));
    }

    fn visit_fn_decl_mut(&mut self, function: &mut FnDecl) {
        self.attrs(&mut function.attrs);
        let generics = function.generics.clone();
        self.with_generics(&generics, |this| walk_fn_decl_mut(this, function));
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        let is_local = self.locals.expr(expr).is_some();
        if let Expr::Ident(name, _) = expr
            && !is_local
            && !self.values.contains(name)
            && !self.generics.contains(name)
        {
            self.name(name);
        }
        match expr {
            // `a..b` and `for` are of the prelude's types, whatever a module
            // calls its own.
            Expr::AssociatedCall { ty: Ty::Path(path, written), args, span, .. }
                if written == span && matches!(path.as_slice(), [name] if is_range_type(name)) =>
            {
                args.iter_mut().for_each(|arg| self.visit_expr_mut(arg));
            }
            Expr::Match { scrutinee, arms, .. } if is_for_step(scrutinee) => {
                for arm in arms {
                    walk_pat_mut(self, &mut arm.pattern);
                    self.visit_expr_mut(&mut arm.body);
                }
            }
            _ => walk_expr_mut(self, expr),
        }
    }

    fn visit_ty_mut(&mut self, ty: &mut Ty) {
        if let Ty::Path(path, _) | Ty::Generic { path, .. } = ty {
            self.path(path);
        }
        walk_ty_mut(self, ty);
    }

    fn visit_pat_mut(&mut self, pattern: &mut Pat) {
        if let Pat::Struct { path, .. } | Pat::Enum { path, .. } = pattern {
            self.path(path);
        }
        walk_pat_mut(self, pattern);
    }
}
