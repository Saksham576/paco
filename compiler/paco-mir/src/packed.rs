//! A field of a `#[repr(packed)]` struct can sit at any address, so a borrow
//! of one whose type has an alignment above 1 is rejected, however the program
//! makes it: `&h.len`, a `&self` method, a capture, a pattern.

use paco_diag::Diagnostic;
use paco_types::Type;

use crate::autodiff::place_type;
use crate::{Body, Place, Rvalue, Statement, TypeLayouts};

/// One `PACO-E0374` for each such borrow in `bodies`.
pub fn check_borrows(bodies: &[(String, Body)], layouts: &TypeLayouts<'_>) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    let mut seen = Vec::new();
    for (_, body) in bodies {
        for (index, block) in body.blocks.iter().enumerate() {
            for (at, statement) in block.statements.iter().enumerate() {
                let Statement::Assign(_, Rvalue::Ref { place, .. }) = statement else { continue };
                let Some((owner, field)) = packed_field(body, place, layouts) else { continue };
                let ty = place_type(body, place, layouts);
                let align = layouts.align_of(&ty);
                let span = body.statement_span(index, at);
                if align > 1 && !seen.contains(&span) {
                    seen.push(span);
                    found.push(misaligned(span, &owner, &field, &ty, align));
                }
            }
        }
    }
    found
}

/// The packed struct that holds `place`, and the fields that lead there.
fn packed_field(body: &Body, mut place: &Place, layouts: &TypeLayouts<'_>) -> Option<(String, String)> {
    let mut path = Vec::new();
    loop {
        let (Place::Field { base, .. } | Place::VariantField { base, .. }) = place else { return None };
        let holder = place_type(body, base, layouts);
        let (behind_borrow, holder) = match pointee(&holder) {
            Some(ty) => (true, ty),
            None => (false, &holder),
        };
        if let Place::Field { field, .. } = place {
            path.push(field.as_str());
        }
        if let Type::Struct(name, _) = holder
            && layouts.is_packed(name)
        {
            path.reverse();
            return Some((name.clone(), path.join(".")));
        }
        if behind_borrow {
            return None;
        }
        place = base;
    }
}

/// The type a borrow, a `Box` or a counted pointer leads to.
pub(crate) fn pointee(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Borrow { ty, .. } => Some(ty),
        Type::Struct(name, args) if matches!(name.as_str(), "Box" | "Rc" | "Arc") => args.first(),
        _ => None,
    }
}

pub(crate) fn misaligned(span: paco_span::Span, owner: &str, field: &str, ty: &Type, align: u64) -> Diagnostic {
    Diagnostic::error(
        "PACO-E0374",
        span,
        format!(
            "this borrows `{field}` of the packed struct `{owner}`, and a borrowed `{}` must be at a multiple of {align}",
            ty.name()
        ),
    )
    .with_note(format!(
        "copy the field into a local first (`let {} = value.{field};`) and borrow the local",
        field.rsplit('.').next().unwrap_or(field)
    ))
}
