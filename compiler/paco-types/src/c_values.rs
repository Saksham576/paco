//! Which types C can take and return by value.

use paco_diag::Reporter;

use crate::repr::Repr;
use crate::{Program, Type, instantiated_struct_fields};

impl Program {
    /// Whether `ty` may cross the C boundary by value.
    pub(crate) fn passes_to_c(&self, ty: &Type) -> bool {
        self.reprs.passes_to_c(ty)
            || matches!(ty, Type::Struct(..)) && self.struct_problem(ty, &mut Vec::new()).is_none()
    }

    /// Why the struct or union `ty` cannot be passed to C by value.
    pub(crate) fn by_value_problem(&self, ty: &Type) -> Option<String> {
        matches!(ty, Type::Struct(..)).then(|| self.struct_problem(ty, &mut Vec::new())).flatten()
    }

    fn struct_problem(&self, ty: &Type, outer: &mut Vec<Type>) -> Option<String> {
        let name = ty.name();
        let spec = self.reprs.of(ty);
        if spec.repr != Repr::C {
            return Some(format!("give `{name}` a `#[repr(C)]` to pass it by value"));
        }
        if spec.packed || spec.align.is_some() {
            return Some(format!(
                "`{name}` is `packed` or has an `align(N)`, and C compilers disagree on how to pass such a struct"
            ));
        }
        // A struct that holds itself has its own diagnostic.
        if outer.contains(ty) {
            return None;
        }
        let mut fields: Vec<_> = instantiated_struct_fields(ty, self, &mut Reporter::new())?.into_iter().collect();
        if fields.is_empty() {
            return Some(format!("`{name}` has no fields, and C has no empty struct"));
        }
        fields.sort_by(|left, right| left.0.cmp(&right.0));
        outer.push(ty.clone());
        let problem = fields.iter().find_map(|(field, ty)| self.field_problem(&name, field, ty, outer));
        outer.pop();
        problem
    }

    fn field_problem(&self, owner: &str, field: &str, ty: &Type, outer: &mut Vec<Type>) -> Option<String> {
        let mut held = ty;
        while let Some((elem, _)) = held.as_array() {
            if held.array_len() == Some(0) {
                return Some(format!("field `{field}` of `{owner}` has no elements, and C has no empty array"));
            }
            held = elem;
        }
        match held {
            Type::Error | Type::Unknown => None,
            Type::Struct(..) => self.struct_problem(held, outer),
            _ if self.reprs.passes_to_c(held) => None,
            _ => Some(format!("field `{field}` of `{owner}` has type `{}`, which C doesn't take by value", ty.name())),
        }
    }
}
