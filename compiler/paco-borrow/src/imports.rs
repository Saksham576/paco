//! The names that a declaration of another module uses, as the module being
//! checked writes them.

use std::collections::HashSet;
use std::rc::Rc;

use paco_syntax::ast::{self, FnDecl, Item, Module, Ty};
use paco_syntax::generators::Lending;

use crate::FunctionSignature;

/// `CharsIter` in `stdlib::string` is `string::CharsIter` outside it, and its
/// type parameter `T` is not the `T` that a program may declare.
#[derive(Default)]
pub(crate) struct ImportedNames<'m> {
    own: HashSet<&'m str>,
    qualifier: Vec<String>,
    /// The types a program may name with one segment.
    types: Rc<HashSet<String>>,
    /// The type parameters in scope that have the name of one of `types`.
    renamed: Vec<String>,
}

/// The name of a type parameter called like a type, which no source can write.
fn apart(name: &str) -> String {
    format!("{name}'")
}

/// The structs and enums of `modules`.
pub(crate) fn type_names<'m>(modules: impl Iterator<Item = &'m Module>) -> HashSet<String> {
    modules.flat_map(declared_types).map(str::to_string).collect()
}

fn declared_types(module: &Module) -> impl Iterator<Item = &str> {
    module.items.iter().filter_map(|item| match item {
        Item::Struct(decl) => Some(decl.name.as_str()),
        Item::Enum(decl) => Some(decl.name.as_str()),
        _ => None,
    })
}

impl<'m> ImportedNames<'m> {
    pub(crate) fn of(module: &'m Module, qualifier: &str, types: &Rc<HashSet<String>>) -> Self {
        let (own, qualifier) = if qualifier.is_empty() {
            Default::default()
        } else {
            (declared_types(module).collect(), qualifier.split("::").map(str::to_string).collect())
        };
        Self { own, qualifier, types: types.clone(), renamed: Vec::new() }
    }

    /// The names inside a declaration with these type parameters, which hide
    /// a type of the same name.
    pub(crate) fn inside(&self, generics: &[ast::GenericParam]) -> Self {
        self.with_params(&ast::generic_names(generics))
    }

    pub(crate) fn with_params(&self, params: &[String]) -> Self {
        let own = self.own.iter().copied().filter(|name| !params.iter().any(|param| param == name));
        let renamed = params.iter().filter(|name| self.types.contains(*name));
        Self {
            own: own.collect(),
            qualifier: self.qualifier.clone(),
            types: self.types.clone(),
            renamed: self.renamed.iter().chain(renamed).cloned().collect(),
        }
    }

    /// The names of `generics`, as the types inside their declaration have them.
    pub(crate) fn params(&self, generics: &[ast::GenericParam]) -> Vec<String> {
        let mut names = ast::generic_names(generics);
        self.rename(&mut names);
        names
    }

    pub(crate) fn rename(&self, names: &mut [String]) {
        names.iter_mut().filter(|name| self.types.contains(*name)).for_each(|name| *name = apart(name));
    }

    /// Sets the parameters of a signature the compiler wrote apart.
    pub(crate) fn separate(&self, signature: &mut FunctionSignature) {
        self.rename(&mut signature.generics);
        signature.params.iter_mut().chain(&mut signature.return_ty).for_each(|ty| self.qualify(ty));
    }

    pub(crate) fn signature(&self, function: &FnDecl, lending: &Lending) -> FunctionSignature {
        let names = self.inside(&function.generics);
        let mut signature = FunctionSignature::of(function, lending);
        names.separate(&mut signature);
        signature
    }

    pub(crate) fn qualified(&self, ty: &Ty) -> Ty {
        let mut ty = ty.clone();
        self.qualify(&mut ty);
        ty
    }

    pub(crate) fn qualify(&self, ty: &mut Ty) {
        match ty {
            Ty::Path(path, _) => self.qualify_path(path),
            Ty::Generic { path, args, .. } => {
                self.qualify_path(path);
                args.iter_mut().for_each(|arg| self.qualify(arg));
            }
            Ty::Tuple(items, _) | Ty::Array(items, _) => items.iter_mut().for_each(|item| self.qualify(item)),
            Ty::Slice(ty, _) | Ty::Borrow { ty, .. } | Ty::RawPointer { ty, .. } | Ty::AssocBinding(_, ty, _) => {
                self.qualify(ty)
            }
            Ty::Fn { params, return_ty, .. } => {
                params.iter_mut().chain(return_ty.as_deref_mut()).for_each(|ty| self.qualify(ty));
            }
            Ty::Dyn { .. }
            | Ty::Infer(_)
            | Ty::Never(_)
            | Ty::Const(..)
            | Ty::DynDim(_)
            | Ty::Expand(..)
            | Ty::Existential(..)
            | Ty::Splice(..) => {}
        }
    }

    fn qualify_path(&self, path: &mut Vec<String>) {
        let [name] = path.as_mut_slice() else { return };
        if self.renamed.contains(name) {
            *name = apart(name);
        } else if self.own.contains(name.as_str()) {
            path.splice(0..0, self.qualifier.iter().cloned());
        }
    }
}
