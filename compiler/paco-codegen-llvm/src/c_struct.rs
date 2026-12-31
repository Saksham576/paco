//! Structs crossing the C boundary by value, as `paco_mir::classify_signature`
//! says each one travels. Everywhere else in this crate a struct is the
//! address of its storage. LLVM does not know C's rules for structs: it
//! assigns registers to the scalars, `byval` and `sret` pointers it is given.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum, FunctionType};
use inkwell::values::{BasicMetadataValueEnum, BasicValueEnum, CallSiteValue, FunctionValue, PointerValue};
use paco_mir::{AbiReg, Body, PassMode, Place, SigAbi};
use paco_types::Type;

use crate::codegen::{Frame, Generator};

fn is_struct(ty: &Type) -> bool {
    matches!(ty, Type::Struct(..))
}

pub(crate) enum Callee<'ctx> {
    Function(FunctionValue<'ctx>),
    Pointer(FunctionType<'ctx>, PointerValue<'ctx>),
}

impl<'ctx> Generator<'ctx, '_, '_> {
    fn abi_reg(&self, reg: AbiReg) -> BasicTypeEnum<'ctx> {
        match reg {
            AbiReg::Int => self.i64().into(),
            AbiReg::F32 => self.context.f32_type().into(),
            AbiReg::F64 => self.context.f64_type().into(),
        }
    }

    /// One register's type, or a struct of several.
    fn returned_pieces(&self, pieces: &[AbiReg]) -> BasicTypeEnum<'ctx> {
        match pieces {
            [piece] => self.abi_reg(*piece),
            _ => {
                let fields: Vec<_> = pieces.iter().map(|piece| self.abi_reg(*piece)).collect();
                self.context.struct_type(&fields, false).into()
            }
        }
    }

    /// How `body` crosses the C boundary, if it is a function C can call that
    /// takes or returns a struct by value.
    pub(crate) fn body_c_abi(&self, body: &Body) -> Option<SigAbi> {
        let params: Vec<Type> = body.locals[..body.param_count].iter().map(|local| local.ty.clone()).collect();
        body.extern_c.then(|| self.c_abi(&params, &body.return_ty)).flatten()
    }

    pub(crate) fn c_abi(&self, params: &[Type], ret: &Type) -> Option<SigAbi> {
        paco_mir::struct_signature(params, ret, self.layouts, self.convention)
    }

    /// The function type with the parameters and result `abi` asks for.
    pub(crate) fn c_fn_type(&self, abi: &SigAbi, params: &[Type], ret: &Type) -> FunctionType<'ctx> {
        let mut types: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
        let result = match &abi.ret {
            PassMode::Indirect { .. } => {
                types.push(self.ptr().into());
                None
            }
            PassMode::Direct(pieces) if is_struct(ret) => Some(self.returned_pieces(pieces)),
            _ => self.llvm_ty(ret),
        };
        for (mode, ty) in abi.params.iter().zip(params) {
            match mode.pieces() {
                _ if !is_struct(ty) => types.extend(self.llvm_ty(ty).map(BasicMetadataTypeEnum::from)),
                Some((skipped, pieces)) => {
                    let regs = std::iter::repeat_n(pieces[0], skipped).chain(pieces.iter().copied());
                    types.extend(regs.map(|piece| BasicMetadataTypeEnum::from(self.abi_reg(piece))));
                }
                None => types.push(self.ptr().into()),
            }
        }
        match result {
            Some(result) => result.fn_type(&types, false),
            None => self.context.void_type().fn_type(&types, false),
        }
    }

    /// The `sret` and `byval` attributes of `abi`, each with the index of the
    /// parameter it belongs to.
    fn c_attributes(&self, abi: &SigAbi, params: &[Type], ret: &Type) -> Vec<(AttributeLoc, Attribute)> {
        let mut attributes = Vec::new();
        let mut on = |index: u32, name: &str, size: u64, align: u64| {
            let bytes = self.i8().array_type(size as u32);
            let kind = Attribute::get_named_enum_kind_id(name);
            attributes.push((AttributeLoc::Param(index), self.context.create_type_attribute(kind, bytes.into())));
            let kind = Attribute::get_named_enum_kind_id("align");
            attributes.push((AttributeLoc::Param(index), self.context.create_enum_attribute(kind, align)));
        };
        let mut index = 0;
        if let PassMode::Indirect { .. } = &abi.ret {
            let (size, align) = self.layouts.size_align(ret);
            on(index, "sret", size, align);
            index += 1;
        }
        for (mode, ty) in abi.params.iter().zip(params) {
            match (mode.pieces(), mode) {
                _ if !is_struct(ty) => index += u32::from(self.llvm_ty(ty).is_some()),
                (Some((skipped, pieces)), _) => index += (skipped + pieces.len()) as u32,
                (None, PassMode::Stack { size, align, .. }) => {
                    on(index, "byval", *size, *align);
                    index += 1;
                }
                (None, _) => index += 1,
            }
        }
        attributes
    }

    pub(crate) fn declare_c(&self, name: &str, abi: &SigAbi, params: &[Type], ret: &Type) {
        let ty = self.c_fn_type(abi, params, ret);
        let function = self.module.add_function(name, ty, Some(inkwell::module::Linkage::External));
        for (location, attribute) in self.c_attributes(abi, params, ret) {
            function.add_attribute(location, attribute);
        }
    }

    /// The pieces stored one after the other at `address`.
    fn load_pieces(&self, pieces: &[AbiReg], address: PointerValue<'ctx>) -> Vec<BasicValueEnum<'ctx>> {
        let mut offset = 0;
        pieces
            .iter()
            .map(|piece| {
                let value = self.load(self.abi_reg(*piece), address, offset);
                offset += piece.size() as i64;
                value
            })
            .collect()
    }

    /// Storage holding `values`, the pieces a struct arrived in.
    fn store_pieces(
        &self,
        frame: &Frame<'ctx, '_>,
        pieces: &[AbiReg],
        values: &[BasicValueEnum<'ctx>],
    ) -> PointerValue<'ctx> {
        let address = self.entry_alloca(frame.entry, pieces.iter().map(|piece| piece.size()).sum(), 8);
        let mut offset = 0;
        for (piece, value) in pieces.iter().zip(values) {
            self.store(address, offset, *value);
            offset += piece.size() as i64;
        }
        address
    }

    /// Turns the values a function was entered with into one value per
    /// parameter, and sets where the function builds the struct it returns.
    pub(crate) fn receive(&self, frame: &mut Frame<'ctx, '_>, abi: &SigAbi) -> Vec<BasicValueEnum<'ctx>> {
        let mut values = frame.function.get_param_iter();
        frame.sret = match &abi.ret {
            PassMode::Indirect { .. } => values.next().map(BasicValueEnum::into_pointer_value),
            mode if is_struct(&frame.body.return_ty) => Some(self.entry_alloca(frame.entry, mode.pieces_size(), 8)),
            _ => None,
        };
        let mut params = Vec::with_capacity(abi.params.len());
        for (mode, local) in abi.params.iter().zip(&frame.body.locals) {
            let value = match mode.pieces() {
                _ if self.llvm_ty(&local.ty).is_none() => None,
                Some((skipped, pieces)) if is_struct(&local.ty) => {
                    let received: Vec<_> = values.by_ref().skip(skipped).take(pieces.len()).collect();
                    Some(self.store_pieces(frame, pieces, &received).into())
                }
                _ => values.next(),
            };
            params.extend(value);
        }
        params
    }

    /// Returns the aggregate stored at `address`, where the caller expects it.
    pub(crate) fn return_aggregate(&self, frame: &Frame<'ctx, '_>, address: PointerValue<'ctx>) {
        let Some(abi) = &frame.c_abi else {
            self.builder.build_return(Some(&address)).expect("ret");
            return;
        };
        match abi.ret.pieces() {
            Some((_, pieces)) => {
                let value = self.load(self.returned_pieces(pieces), address, 0);
                self.builder.build_return(Some(&value)).expect("ret");
            }
            None => {
                self.builder.build_return(None).expect("ret");
            }
        }
    }

    /// Calls `callee`, whose arguments have the given types and values, and
    /// writes what it returns to `destination`.
    pub(crate) fn call_c(
        &self,
        frame: &Frame<'ctx, '_>,
        callee: Callee<'ctx>,
        abi: &SigAbi,
        (types, values): (&[Type], &[BasicValueEnum<'ctx>]),
        destination: Option<&Place>,
    ) {
        let result_ty = destination.map_or(Type::Unit, |place| self.place_ty(frame, place));
        let mut passed: Vec<BasicValueEnum<'ctx>> = Vec::new();
        let mut result_address = None;
        if let PassMode::Indirect { .. } = &abi.ret {
            let (size, align) = self.layouts.size_align(&result_ty);
            let address = self.entry_alloca(frame.entry, size, align);
            result_address = Some(address);
            passed.push(address.into());
        }
        for ((ty, value), mode) in types.iter().zip(values).zip(&abi.params) {
            if !is_struct(ty) {
                passed.push(self.llvm_ty(ty).map_or(*value, |ty| self.coerce(*value, ty)));
                continue;
            }
            let size = self.layouts.size_of(ty);
            let room = match mode {
                PassMode::Stack { size: room, .. } => *room,
                _ => mode.pieces_size(),
            };
            let copy = self.entry_alloca(frame.entry, size.max(room), 8);
            self.memcpy(copy, self.as_ptr(*value), size);
            match mode.pieces() {
                Some((skipped, pieces)) => {
                    passed.extend(std::iter::repeat_n(self.abi_reg(pieces[0]).const_zero(), skipped));
                    passed.extend(self.load_pieces(pieces, copy));
                }
                None => passed.push(copy.into()),
            }
        }
        let args: Vec<BasicMetadataValueEnum<'ctx>> = passed.into_iter().map(Into::into).collect();
        let call: CallSiteValue<'ctx> = match callee {
            Callee::Function(function) => self.builder.build_call(function, &args, ""),
            Callee::Pointer(ty, pointer) => self.builder.build_indirect_call(ty, pointer, &args, ""),
        }
        .expect("call");
        for (location, attribute) in self.c_attributes(abi, types, &result_ty) {
            call.add_attribute(location, attribute);
        }
        self.check_unwinding();
        let Some(place) = destination else { return };
        let value = match (result_address, call.try_as_basic_value().basic()) {
            (Some(address), _) => address.into(),
            (None, Some(value)) if is_struct(&result_ty) => {
                let address = self.entry_alloca(frame.entry, abi.ret.pieces_size(), 8);
                self.store(address, 0, value);
                address.into()
            }
            (None, value) => value.expect("call returns a value"),
        };
        self.write_place(frame, place, value);
    }
}
