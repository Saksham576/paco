//! Lowering of the explicit overflow methods on integers (`wrapping_add`,
//! `saturating_sub`, `checked_mul`, `overflowing_add`, ...).

use super::*;

impl Lowerer<'_> {
    pub(super) fn lower_overflow_method(
        &mut self,
        receiver: &Expr,
        family: &str,
        operation: &str,
        arg: Option<&Expr>,
        width: IntWidth,
        result_ty: Type,
    ) -> Operand {
        let ty = Type::Int(width);
        let mut operands = self.lower_operand_values(std::iter::once(receiver).chain(arg)).into_iter();
        let (left, right) = match (operands.next(), operands.next()) {
            (Some(left), Some(right)) => (left, right),
            // `-x` is `0 - x`, and overflows when it does.
            (Some(value), None) => (Operand::Constant(Constant::Int(0, width)), value),
            _ => unreachable!("a method call has a receiver"),
        };
        if let (true, Some(arg)) = (matches!(operation, "shl" | "shr"), arg) {
            let Type::Int(amount_width) = self.type_of(arg) else { unreachable!("a shift amount is an integer") };
            return self.lower_overflow_shift(left, right, family, operation, (width, amount_width), result_ty);
        }
        if matches!(operation, "div" | "rem") {
            return self.lower_overflow_division(left, right, family, operation, width, result_ty);
        }
        let (wrapping, overflows) = match operation {
            "add" => (BinOp::WrappingAdd, BinOp::AddOverflows),
            "sub" | "neg" => (BinOp::WrappingSub, BinOp::SubOverflows),
            _ => (BinOp::WrappingMul, BinOp::MulOverflows),
        };
        let wrapped = self.binary(wrapping, left.clone(), right.clone(), ty.clone());
        if family == "wrapping" {
            return wrapped;
        }
        let overflowed = self.compare(overflows, left.clone(), right.clone());
        match family {
            "overflowing" => self.with_flag(wrapped, overflowed, result_ty),
            "checked" => self.none_if(overflowed, wrapped, result_ty),
            _ => {
                let operation = if operation == "neg" { "sub" } else { operation };
                let bound = self.saturation_bound(operation, left, right, width);
                self.select(overflowed, Rvalue::Use(bound), Rvalue::Use(wrapped), ty)
            }
        }
    }

    /// `shl` and `shr`: an amount that is negative or not less than the width
    /// overflows. Its low bits are the amount that is used.
    fn lower_overflow_shift(
        &mut self,
        value: Operand,
        amount: Operand,
        family: &str,
        operation: &str,
        (width, amount_width): (IntWidth, IntWidth),
        result_ty: Type,
    ) -> Operand {
        let mask = Operand::Constant(Constant::Int(width.bytes() as i64 * 8 - 1, amount_width));
        let masked = self.binary(BinOp::BitAnd, amount.clone(), mask, Type::Int(amount_width));
        let op = if operation == "shl" { BinOp::Shl } else { BinOp::Shr };
        let shifted = self.binary(op, value, masked.clone(), Type::Int(width));
        if family == "wrapping" {
            return shifted;
        }
        let overflowed = self.compare(BinOp::Ne, masked, amount);
        if family == "checked" {
            self.none_if(overflowed, shifted, result_ty)
        } else {
            self.with_flag(shifted, overflowed, result_ty)
        }
    }

    /// `div` and `rem`: only `MIN / -1` overflows, since `MIN % -1` is 0. A
    /// zero divisor is `None` for `checked_*` and panics in the other families.
    fn lower_overflow_division(
        &mut self,
        left: Operand,
        right: Operand,
        family: &str,
        operation: &str,
        width: IntWidth,
        result_ty: Type,
    ) -> Operand {
        let ty = Type::Int(width);
        let constant = |value: i128| Operand::Constant(Constant::Int(width.from_i128(value), width));
        let (min, max) = width.range();
        let op = if operation == "div" { BinOp::Div } else { BinOp::Rem };
        let overflowed = if op == BinOp::Div && width.is_signed() {
            let is_min = self.compare(BinOp::Eq, left.clone(), constant(min));
            let minus_one = self.compare(BinOp::Eq, right.clone(), constant(-1));
            self.compare(BinOp::And, is_min, minus_one)
        } else {
            Operand::Constant(Constant::Bool(false))
        };
        if family == "checked" {
            let zero = self.compare(BinOp::Eq, right.clone(), constant(0));
            let fails = self.compare(BinOp::Or, zero, overflowed);
            let divisor = self.select(fails.clone(), Rvalue::Use(constant(1)), Rvalue::Use(right), ty.clone());
            let value = self.binary(op, left, divisor, ty);
            return self.none_if(fails, value, result_ty);
        }
        let bound = constant(if family == "saturating" { max } else { min });
        let value = self.select(overflowed.clone(), Rvalue::Use(bound), Rvalue::BinaryOp(op, left, right), ty);
        if family == "overflowing" { self.with_flag(value, overflowed, result_ty) } else { value }
    }

    fn with_flag(&mut self, value: Operand, overflowed: Operand, ty: Type) -> Operand {
        let result = self.declare_local(None, ty.clone(), false);
        self.push(Statement::Assign(
            Place::Local(result),
            Rvalue::Aggregate { ty, variant: None, fields: vec![value, overflowed] },
        ));
        Operand::Copy(Place::Local(result))
    }

    fn none_if(&mut self, condition: Operand, value: Operand, ty: Type) -> Operand {
        let none = Rvalue::Aggregate { ty: ty.clone(), variant: Some("None".to_string()), fields: Vec::new() };
        let some = Rvalue::Aggregate { ty: ty.clone(), variant: Some("Some".to_string()), fields: vec![value] };
        self.select(condition, none, some, ty)
    }

    /// The value a saturating operation clamps to when it overflows.
    fn saturation_bound(&mut self, operation: &str, left: Operand, right: Operand, width: IntWidth) -> Operand {
        let (min, max) = width.range();
        let min = Operand::Constant(Constant::Int(width.from_i128(min), width));
        let max = Operand::Constant(Constant::Int(width.from_i128(max), width));
        if !width.is_signed() {
            return if operation == "sub" { min } else { max };
        }
        let zero = Operand::Constant(Constant::Int(0, width));
        let right_negative = self.compare(BinOp::Lt, right, zero.clone());
        let toward_min = match operation {
            "add" => right_negative,
            "sub" => self.compare(BinOp::Eq, right_negative, Operand::Constant(Constant::Bool(false))),
            _ => {
                let left_negative = self.compare(BinOp::Lt, left, zero);
                self.compare(BinOp::Ne, left_negative, right_negative)
            }
        };
        self.select(toward_min, Rvalue::Use(min), Rvalue::Use(max), Type::Int(width))
    }

    /// A new local holding `when_true` or `when_false`, evaluating only the
    /// one `condition` picks.
    fn select(&mut self, condition: Operand, when_true: Rvalue, when_false: Rvalue, ty: Type) -> Operand {
        let target = self.declare_local(None, ty, false);
        let then_id = self.reserve_block();
        let else_id = self.reserve_block();
        let join_id = self.reserve_block();
        self.finish_current(Terminator::SwitchInt {
            discriminant: condition,
            targets: vec![(1, then_id)],
            otherwise: else_id,
        });
        self.switch_to(then_id);
        self.push(Statement::Assign(Place::Local(target), when_true));
        self.finish_current(Terminator::Goto(join_id));
        self.switch_to(else_id);
        self.push(Statement::Assign(Place::Local(target), when_false));
        self.finish_current(Terminator::Goto(join_id));
        self.switch_to(join_id);
        Operand::Copy(Place::Local(target))
    }
}
