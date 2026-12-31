//! Lowering of `[value; N]` and of the view a `&[T; N]` gives.

use super::*;

fn number(value: i64) -> Operand {
    Operand::Constant(Constant::Int(value, IntWidth::I64))
}

/// `N`, of the type `[T; N]`.
pub(super) fn array_length(array: &Type) -> Operand {
    number(crate::arrays::elements(array) as i64)
}

impl Lowerer<'_> {
    /// `[value; N]` of type `ty`: `value` is evaluated once, whatever `N` is,
    /// and copied into each element.
    pub(super) fn lower_repeat(&mut self, value: &Expr, ty: Type) -> Rvalue {
        let elem = ty.as_array().map_or(Type::Unknown, |(elem, _)| elem.clone());
        let operand = self.lower_operand(value);
        let zeros = Rvalue::Aggregate { ty: ty.clone(), variant: None, fields: Vec::new() };
        let is_zero =
            matches!(operand, Operand::Constant(Constant::Int(0, _) | Constant::Float(0, _) | Constant::Bool(false)));
        if is_zero || elem == Type::Unit {
            return zeros;
        }
        let held = self.declare_local(None, elem, false);
        self.push(Statement::Assign(Place::Local(held), Rvalue::Use(operand)));
        let array = self.declare_local(None, ty.clone(), false);
        self.push(Statement::Assign(Place::Local(array), zeros));
        let index = self.declare_local(None, Type::Int(IntWidth::I64), false);
        self.push(Statement::Assign(Place::Local(index), Rvalue::Use(number(0))));
        let [header, body, done] = [self.reserve_block(), self.reserve_block(), self.reserve_block()];
        self.finish_current(Terminator::Goto(header));
        self.switch_to(header);
        let at = || Operand::Copy(Place::Local(index));
        let more = self.binary(BinOp::Lt, at(), array_length(&ty), Type::Bool);
        self.finish_current(Terminator::SwitchInt { discriminant: more, targets: vec![(1, body)], otherwise: done });
        self.switch_to(body);
        let element = Place::Index { base: Box::new(Place::Local(array)), index: Box::new(at()) };
        self.push(Statement::Assign(element, Rvalue::Use(Operand::Copy(Place::Local(held)))));
        self.push(Statement::Assign(Place::Local(index), Rvalue::BinaryOp(BinOp::WrappingAdd, at(), number(1))));
        self.finish_current(Terminator::Goto(header));
        self.switch_to(done);
        Rvalue::Use(Operand::Move(Place::Local(array)))
    }

    /// `receiver.len()` on an array or a slice.
    pub(super) fn lower_len(&mut self, receiver: &Expr, receiver_ty: &Type) -> Option<Operand> {
        if matches!(strip_borrow(receiver_ty), Type::Array(_)) {
            if has_effects(receiver) {
                self.lower_place(receiver);
            }
            return Some(array_length(strip_borrow(receiver_ty)));
        }
        slice_elem_ty(receiver_ty)?;
        let place = self.lower_place(receiver);
        let len = self.declare_local(None, Type::Int(IntWidth::I64), false);
        self.push(Statement::Assign(Place::Local(len), Rvalue::SliceLen(place)));
        Some(Operand::Copy(Place::Local(len)))
    }

    /// `expr`, a borrow of an array, as `target`, the borrow of a `[]T`.
    pub(super) fn lower_array_view(&mut self, expr: &Expr, target: &Type) -> Operand {
        let ty = self.type_of(expr);
        let array = strip_borrow(&ty).clone();
        let borrow = self.lower_operand(expr);
        let end = array_length(&array);
        let place = Place::Deref { address: Box::new(borrow), ty: array };
        let view = self.declare_local(None, paco_types::erase_symbolic(&self.symbolic(target)), false);
        self.push(Statement::Assign(Place::Local(view), Rvalue::Subslice { place, start: number(0), end }));
        Operand::Copy(Place::Local(view))
    }
}
