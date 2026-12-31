//! Code for a suspended `iter fn` ([`paco_mir::generator`]).

use inkwell::values::{BasicValueEnum, PointerValue};

use paco_mir::generator::{FINISHED, GeneratorFrame, RESUME_OFFSET, RESUME_PARAMS, STATE_OFFSET};
use paco_mir::{BasicBlockId, Local, Operand, Place};

use crate::codegen::{Frame, Generator, block_index};

/// The block of the generator whose resume function is being defined.
#[derive(Clone, Copy)]
pub(crate) struct Suspended<'ctx, 'b> {
    pub(crate) frame: &'b GeneratorFrame,
    pub(crate) block: PointerValue<'ctx>,
}

impl<'ctx> Generator<'ctx, '_, '_> {
    /// The address of a part of the block that is kept at `offset`.
    pub(crate) fn kept(&self, suspended: Suspended<'ctx, '_>, offset: Option<u64>) -> Option<PointerValue<'ctx>> {
        Some(self.offset(suspended.block, offset? as i64))
    }

    /// Goes on from where the body stopped, or drops what it holds when there
    /// is no place for an item.
    pub(crate) fn enter_generator(&self, frame: &Frame<'ctx, '_>, suspended: Suspended<'ctx, '_>) {
        let builder = &self.builder;
        let item = frame.function.get_nth_param(1).expect("the item's address").into_pointer_value();
        let state = self.load(self.i64().into(), suspended.block, i64::from(STATE_OFFSET)).into_int_value();
        self.set_state(suspended, FINISHED);
        let [resume, cancel, finished] = [(); 3].map(|()| self.block(frame.function));
        let has_place = builder.build_is_not_null(item, "").expect("icmp");
        builder.build_conditional_branch(has_place, resume, cancel).expect("br");

        builder.position_at_end(cancel);
        let flags = &suspended.frame.flags;
        for local in (0..flags.len()).rev().filter(|local| flags[*local].is_some()) {
            self.drop_local_if_owned(frame, Local(local as u32), true);
        }
        builder.build_unconditional_branch(finished).expect("br");

        builder.position_at_end(resume);
        let point =
            |point: &BasicBlockId| (self.int(suspended.frame.state_of(*point)), frame.blocks[block_index(*point)]);
        let not_started = (self.int(0), frame.blocks[0]);
        let cases: Vec<_> = [not_started].into_iter().chain(suspended.frame.resume_points.iter().map(point)).collect();
        builder.build_switch(state, finished, &cases).expect("switch");

        builder.position_at_end(finished);
        self.return_yielded(false);
    }

    pub(crate) fn yield_item(&self, frame: &Frame<'ctx, '_>, value: &Operand, resume: BasicBlockId) {
        let suspended = frame.suspended.expect("`yield` is only in a resume function");
        let ty = self.operand_ty(frame, value);
        if self.llvm_ty(&ty).is_some() {
            let value = self.owned_operand(frame, value);
            let item = self.as_ptr(self.read_place(frame, &Place::Local(Local(1))));
            self.store_field(value, &ty, item, 0);
        }
        self.set_state(suspended, suspended.frame.state_of(resume));
        self.return_yielded(true);
    }

    /// Allocates a generator that owns `args`, and gives its address.
    pub(crate) fn new_generator(
        &self,
        frame: &Frame<'ctx, '_>,
        resume: &str,
        args: &[Operand],
    ) -> BasicValueEnum<'ctx> {
        let layout = &self.frames[resume];
        let block = self.as_ptr(self.zeroed(self.int(1).into(), layout.size as i64, layout.align, 0));
        let function = self.module.get_function(resume).expect("the resume function is declared");
        self.store(block, i64::from(RESUME_OFFSET), function.as_global_value().as_pointer_value().into());
        for (index, arg) in args.iter().enumerate() {
            let local = RESUME_PARAMS + index;
            let Some(offset) = layout.locals[local] else { continue };
            let ty = self.operand_ty(frame, arg);
            let value = self.owned_operand(frame, arg);
            self.store_field(value, &ty, block, offset as i64);
            if let Some(flag) = layout.flags[local] {
                self.store(block, flag as i64, self.i8().const_int(1, false).into());
            }
        }
        block.into()
    }

    fn set_state(&self, suspended: Suspended<'ctx, '_>, state: i64) {
        self.store(suspended.block, i64::from(STATE_OFFSET), self.int(state).into());
    }

    fn return_yielded(&self, yielded: bool) {
        self.builder.build_return(Some(&self.i8().const_int(u64::from(yielded), false))).expect("ret");
    }
}
