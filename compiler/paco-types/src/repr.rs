//! `#[repr(...)]`: which layout a struct or enum asks for, and the integer
//! value of each variant of an enum that has one.

use std::collections::{HashMap, HashSet};

use paco_diag::Diagnostic;
use paco_span::Span;
use paco_syntax::ast::{
    self, Attribute, AttributeArg, BinaryOp, EnumDecl, Expr, Item, Literal, Module, StructDecl, UnaryOp,
};

use crate::{IntWidth, Type};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Repr {
    /// No `#[repr]`: the layout is the compiler's choice.
    #[default]
    Default,
    /// `#[repr(C)]`.
    C,
    /// `#[repr(u8)]` and the like, on an enum.
    Int(IntWidth),
}

impl Repr {
    /// The integer an enum with this repr is stored as; C's `enum` is an `int`.
    pub fn enum_width(self) -> Option<IntWidth> {
        match self {
            Repr::Default => None,
            Repr::C => Some(IntWidth::I32),
            Repr::Int(width) => Some(width),
        }
    }
}

/// Everything a `#[repr]` asks for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReprSpec {
    pub repr: Repr,
    /// `packed`: fields in declaration order without padding, alignment 1.
    pub packed: bool,
    /// `align(N)`: the alignment is at least `N`.
    pub align: Option<u64>,
    /// A `union`: every field at offset 0.
    pub is_union: bool,
}

impl ReprSpec {
    /// `#[repr(C)]` and nothing else.
    pub const C: ReprSpec = ReprSpec { repr: Repr::C, packed: false, align: None, is_union: false };

    /// Whether the program can rely on where each byte is, which leaves no
    /// room for the hidden one of a type with `drop`.
    pub fn fixes_layout(self) -> bool {
        self.repr != Repr::Default || self.packed
    }
}

const MAX_ALIGN: i128 = 4096;

fn error(span: Span, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error("PACO-E0375", span, message))
}

fn layout_error(span: Span, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error("PACO-E0373", span, message))
}

fn repr_of(attrs: &[Attribute]) -> Result<ReprSpec, Box<Diagnostic>> {
    let mut reprs = attrs.iter().filter(|attr| attr.name == "repr");
    let Some(attr) = reprs.next() else { return Ok(ReprSpec::default()) };
    if let Some(second) = reprs.next() {
        return Err(error(second.span, "a type takes one `#[repr]`"));
    }
    if attr.args.is_empty() {
        return Err(error(
            attr.span,
            "`#[repr]` takes `C`, `packed`, `align(N)`, or an integer type on an enum, separated by commas",
        ));
    }
    let mut spec = ReprSpec::default();
    for arg in &attr.args {
        match arg {
            AttributeArg::Path(path, span) => match path.as_slice() {
                [name] if name == "packed" => spec.packed = true,
                [name] if name == "align" => return Err(align_error(*span)),
                [name] => {
                    let repr = if name == "C" { Some(Repr::C) } else { IntWidth::from_name(name).map(Repr::Int) };
                    let Some(repr) = repr else { return Err(unknown_repr(*span, name)) };
                    if spec.repr != Repr::Default {
                        return Err(error(*span, "a `#[repr]` takes one of `C` and an integer type"));
                    }
                    spec.repr = repr;
                }
                _ => return Err(unknown_repr(*span, &path.join("::"))),
            },
            AttributeArg::Call(name, args, span) if name == "align" => {
                let [AttributeArg::Literal(Literal::Int(align), _)] = args.as_slice() else {
                    return Err(align_error(*span));
                };
                if !(1..=MAX_ALIGN).contains(align) || align.count_ones() != 1 {
                    return Err(align_error(*span));
                }
                if spec.align.is_some() {
                    return Err(layout_error(*span, "a `#[repr]` takes one `align(N)`"));
                }
                spec.align = u64::try_from(*align).ok();
            }
            AttributeArg::Call(name, _, span)
            | AttributeArg::Assign(name, _, span)
            | AttributeArg::AssignLiteral(name, _, span) => return Err(unknown_repr(*span, name)),
            AttributeArg::Literal(_, span) => return Err(unknown_repr(*span, "a literal")),
            AttributeArg::Nested(nested) => return Err(unknown_repr(nested.span, &nested.name)),
        }
    }
    if spec.packed && spec.align.is_some() {
        return Err(layout_error(attr.span, "`packed` and `align(N)` contradict each other; keep one"));
    }
    Ok(spec)
}

fn align_error(span: Span) -> Box<Diagnostic> {
    layout_error(span, format!("`align` takes a power of two between 1 and {MAX_ALIGN}, as in `align(64)`"))
}

fn unknown_repr(span: Span, name: &str) -> Box<Diagnostic> {
    layout_error(
        span,
        format!("unknown representation `{name}`; use `C`, `packed`, `align(N)`, or an integer type on an enum"),
    )
}

fn repr_span(attrs: &[Attribute]) -> Span {
    attrs.iter().find(|attr| attr.name == "repr").map_or(Span::new_root(0, 0), |attr| attr.span)
}

pub fn struct_repr(decl: &StructDecl) -> Result<ReprSpec, Box<Diagnostic>> {
    let attrs = &decl.attrs;
    let spec = repr_of(attrs)?;
    match spec.repr {
        Repr::Int(width) => Err(error(
            repr_span(attrs),
            format!("`#[repr({})]` applies to an enum; a struct takes `#[repr(C)]`", width.name()),
        )),
        _ => Ok(ReprSpec { is_union: decl.is_union, ..spec }),
    }
}

/// What the `#[repr]` of an enum asks for, before its variants are checked.
pub fn enum_repr_spec(attrs: &[Attribute]) -> Result<ReprSpec, Box<Diagnostic>> {
    let spec = repr_of(attrs)?;
    if spec.packed {
        return Err(layout_error(repr_span(attrs), "`packed` applies to a struct, not to an enum"));
    }
    Ok(spec)
}

/// The module-level constants a variant's value may name.
pub type Consts<'a> = HashMap<&'a str, &'a Expr>;

pub fn module_consts(module: &Module) -> Consts<'_> {
    module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Const(decl) => Some((decl.name.as_str(), &decl.value)),
            _ => None,
        })
        .collect()
}

/// An enum's integer type and the value of each variant, in declaration
/// order; `None` without a `#[repr]`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnumRepr {
    pub width: IntWidth,
    pub values: Vec<i128>,
}

pub fn enum_repr(decl: &EnumDecl, consts: &Consts<'_>) -> Result<Option<EnumRepr>, Box<Diagnostic>> {
    let Some(width) = enum_repr_spec(&decl.attrs)?.repr.enum_width() else {
        return match decl.variants.iter().find(|variant| variant.discriminant.is_some()) {
            Some(variant) => Err(Box::new(
                error(
                    variant.span,
                    format!("variant `{}` has a value, but `{}` has no `#[repr]`", variant.name, decl.name),
                )
                .with_note("only an enum with `#[repr(C)]` or an integer `#[repr]` has values a program can see"),
            )),
            None => Ok(None),
        };
    };
    if let Some(variant) = decl.variants.iter().find(|variant| variant.fields != ast::VariantFields::Unit) {
        return Err(error(
            variant.span,
            format!("`#[repr]` needs an enum without payloads, and variant `{}` has one", variant.name),
        ));
    }
    if decl.variants.is_empty() {
        return Err(error(decl.span, format!("`#[repr]` needs a variant, and `{}` has none", decl.name)));
    }
    let mut values: Vec<i128> = Vec::with_capacity(decl.variants.len());
    let mut seen: HashMap<i128, &str> = HashMap::new();
    for variant in &decl.variants {
        let value = match &variant.discriminant {
            Some(expr) => evaluate(expr, consts, &mut HashSet::new()).ok_or_else(|| {
                Box::new(Diagnostic::error(
                    "PACO-E0318",
                    variant.span,
                    format!("the value of variant `{}` is not a constant integer", variant.name),
                ))
            })?,
            None => values.last().map_or(0, |previous| previous + 1),
        };
        let (min, max) = width.range();
        if !(min..=max).contains(&value) {
            return Err(Box::new(Diagnostic::error(
                "PACO-E0329",
                variant.span,
                format!(
                    "the value `{value}` of variant `{}` does not fit in `{}` (range {min}..={max})",
                    variant.name,
                    width.name()
                ),
            )));
        }
        if let Some(first) = seen.insert(value, &variant.name) {
            return Err(error(
                variant.span,
                format!("variants `{first}` and `{}` have the same value `{value}`", variant.name),
            ));
        }
        values.push(value);
    }
    Ok(Some(EnumRepr { width, values }))
}

/// Integer literals, module constants and arithmetic on them. `visiting`
/// holds the constants being expanded, so a cyclic one ends.
pub(crate) fn evaluate(expr: &Expr, consts: &Consts<'_>, visiting: &mut HashSet<String>) -> Option<i128> {
    match expr {
        Expr::Literal(Literal::Int(value), _) => Some(*value),
        Expr::Ident(name, _) => {
            if !visiting.insert(name.clone()) {
                return None;
            }
            let value = evaluate(consts.get(name.as_str())?, consts, visiting);
            visiting.remove(name);
            value
        }
        Expr::Unary { op, expr, .. } => {
            let value = evaluate(expr, consts, visiting)?;
            match op {
                UnaryOp::Neg => value.checked_neg(),
                _ => None,
            }
        }
        Expr::Binary { op, left, right, .. } => {
            let left = evaluate(left, consts, visiting)?;
            let right = evaluate(right, consts, visiting)?;
            match op {
                BinaryOp::Add => left.checked_add(right),
                BinaryOp::Sub => left.checked_sub(right),
                BinaryOp::Mul => left.checked_mul(right),
                BinaryOp::Div => left.checked_div(right),
                BinaryOp::Rem => left.checked_rem(right),
                BinaryOp::BitAnd => Some(left & right),
                BinaryOp::BitOr => Some(left | right),
                BinaryOp::BitXor => Some(left ^ right),
                // Beyond 64 bits nothing fits an enum's integer type.
                BinaryOp::Shl if (0..64).contains(&right) => left.checked_mul(1i128 << right),
                BinaryOp::Shr if (0..64).contains(&right) => Some(left >> right),
                _ => None,
            }
        }
        _ => None,
    }
}

/// How each user type is represented, by the name a [`Type`] carries.
#[derive(Default)]
pub(crate) struct Reprs {
    specs: HashMap<String, ReprSpec>,
    /// The types each type holds by value, as its module writes them.
    holds: HashMap<String, (String, Vec<String>)>,
}

impl Reprs {
    /// Records `module`'s types; a later module's plain name wins. An invalid
    /// `#[repr]` is reported where the type is declared and counts as none.
    pub(crate) fn add_module(&mut self, module: &Module, qualifier: &str) {
        for item in &module.items {
            let mut held = Vec::new();
            let (name, spec) = match item {
                Item::Struct(decl) => {
                    decl.fields.iter().for_each(|field| held_by_value(&field.ty, &mut held));
                    (&decl.name, struct_repr(decl))
                }
                Item::Enum(decl) => {
                    let types = decl.variants.iter().flat_map(|variant| variant.fields.types());
                    types.for_each(|ty| held_by_value(ty, &mut held));
                    (&decl.name, enum_repr_spec(&decl.attrs))
                }
                _ => continue,
            };
            let spec = spec.unwrap_or_default();
            let holds = (qualifier.to_string(), held);
            if !qualifier.is_empty() {
                self.specs.insert(format!("{qualifier}::{name}"), spec);
                self.holds.insert(format!("{qualifier}::{name}"), holds.clone());
            }
            self.specs.insert(name.clone(), spec);
            self.holds.insert(name.clone(), holds);
        }
    }

    pub(crate) fn of(&self, ty: &Type) -> ReprSpec {
        match ty {
            Type::Struct(name, _) | Type::Enum(name, _) => self.named(name),
            _ => ReprSpec::default(),
        }
    }

    pub(crate) fn named(&self, name: &str) -> ReprSpec {
        self.specs.get(name).copied().unwrap_or_default()
    }

    /// The type with an `align(N)` that a value of type `ty` holds, itself
    /// included.
    pub(crate) fn aligned_part(&self, ty: &Type) -> Option<String> {
        match ty {
            Type::Struct(name, _) | Type::Enum(name, _) => self.aligned_part_of(name, &mut HashSet::new()),
            Type::Tuple(items) | Type::Array(items) => items.iter().find_map(|item| self.aligned_part(item)),
            _ => None,
        }
    }

    fn aligned_part_of(&self, name: &str, visited: &mut HashSet<String>) -> Option<String> {
        if self.named(name).align.is_some() {
            return Some(name.to_string());
        }
        if !visited.insert(name.to_string()) {
            return None;
        }
        let (module, held) = self.holds.get(name)?;
        held.iter().find_map(|held| {
            let qualified = format!("{module}::{held}");
            let key = if self.holds.contains_key(&qualified) { &qualified } else { held };
            self.aligned_part_of(key, visited)
        })
    }

    /// The integer type a field-less enum with a `#[repr]` is stored as.
    pub(crate) fn enum_width(&self, ty: &Type) -> Option<IntWidth> {
        matches!(ty, Type::Enum(..)).then(|| self.of(ty).repr.enum_width()).flatten()
    }

    /// Whether `ty` may cross the C boundary by value.
    pub(crate) fn passes_to_c(&self, ty: &Type) -> bool {
        match ty {
            Type::Int(_) | Type::Bool | Type::RawPointer { .. } | Type::Fn(_, _, Some(_), ..) => true,
            // The narrower formats have no register class the backends agree
            // on with a C compiler.
            Type::Float(width) => width.bytes() >= 4,
            _ => self.enum_width(ty).is_some() && self.of(ty).align.is_none(),
        }
    }

    /// Whether C can read a field of type `ty`.
    pub(crate) fn readable_in_c(&self, ty: &Type) -> bool {
        if let Some((elem, _)) = ty.as_array() {
            return self.readable_in_c(elem);
        }
        matches!(ty, Type::Float(_))
            || matches!(ty, Type::Struct(..)) && self.of(ty).repr == Repr::C
            || self.enum_width(ty).is_some()
            || self.passes_to_c(ty)
    }
}

/// Adds the names of the types a field of type `ty` holds by value.
fn held_by_value(ty: &ast::Ty, held: &mut Vec<String>) {
    match ty {
        ast::Ty::Path(path, _) | ast::Ty::Generic { path, .. } => held.push(path.join("::")),
        ast::Ty::Array(args, _) => held_by_value(&args[0], held),
        ast::Ty::Tuple(items, _) => items.iter().for_each(|item| held_by_value(item, held)),
        _ => {}
    }
}
