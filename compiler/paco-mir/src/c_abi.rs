//! Enums with a `#[repr]` cross the C boundary as the integer they are
//! stored as. MIR keeps every enum an aggregate, which both backends hand
//! over by address, so [`lower_c_abi`] rewrites the boundary itself: what an
//! `extern "C"` function takes and returns, and the calls that reach one.

mod classify;

use std::collections::HashMap;

use paco_types::{IntWidth, Type};

use crate::autodiff::{map_statement, map_terminator};
use crate::{
    BasicBlock, BasicBlockId, BlockSpans, Body, CallTarget, Local, LocalDecl, Operand, Place, Rvalue, Statement,
    Terminator, TypeLayouts,
};

pub use classify::{AbiReg, CAbi, PassMode, SigAbi, classify_signature, struct_signature};

type Signature = (String, Vec<Type>, Type);

fn declare(locals: &mut Vec<LocalDecl>, ty: Type) -> Local {
    locals.push(LocalDecl { name: None, ty, mutable: false });
    Local(locals.len() as u32 - 1)
}

/// The integer of type `width` that the enum at `place` is stored as.
pub(crate) fn enum_to_int(
    locals: &mut Vec<LocalDecl>,
    statements: &mut Vec<Statement>,
    place: Place,
    width: IntWidth,
) -> Operand {
    let tag = declare(locals, Type::Int(IntWidth::I64));
    statements.push(Statement::Assign(Place::Local(tag), Rvalue::Discriminant(place)));
    let int = declare(locals, Type::Int(width));
    let operand = Operand::Copy(Place::Local(tag));
    statements.push(Statement::Assign(Place::Local(int), Rvalue::Cast { operand, target: Type::Int(width) }));
    Operand::Copy(Place::Local(int))
}

/// Stores the integer in `int` as the enum `ty` in `destination`.
pub(crate) fn int_to_enum(
    locals: &mut Vec<LocalDecl>,
    statements: &mut Vec<Statement>,
    int: Local,
    ty: &Type,
    destination: Place,
) {
    let pointer = declare(locals, Type::RawPointer { mutable: false, ty: Box::new(ty.clone()) });
    let place = Place::Local(int);
    statements.push(Statement::Assign(Place::Local(pointer), Rvalue::Ref { mutable: false, place }));
    let stored = Place::Deref { address: Box::new(Operand::Copy(Place::Local(pointer))), ty: ty.clone() };
    statements.push(Statement::Assign(destination, Rvalue::Use(Operand::Copy(stored))));
}

/// Rewrites every `extern "C"` body, every direct call to one or to a
/// function in `externs`, and `externs` itself. Runs once, right before code
/// generation.
pub fn lower_c_abi(bodies: &mut [(String, Body)], externs: &mut [Signature], layouts: &TypeLayouts<'_>) {
    let crosses =
        |params: &[Type], ret: &Type| params.iter().chain([ret]).any(|ty| layouts.enum_repr_width(ty).is_some());
    let mut callees: HashMap<String, (Vec<Type>, Type)> = HashMap::new();
    for (name, params, ret) in externs.iter_mut() {
        if crosses(params, ret) {
            callees.insert(name.clone(), (params.clone(), ret.clone()));
            for ty in params.iter_mut().chain([ret]) {
                if let Some(width) = layouts.enum_repr_width(ty) {
                    *ty = Type::Int(width);
                }
            }
        }
    }
    for (name, body) in bodies.iter().filter(|(_, body)| body.extern_c) {
        let params: Vec<Type> = body.locals[..body.param_count].iter().map(|local| local.ty.clone()).collect();
        if crosses(&params, &body.return_ty) {
            callees.insert(name.clone(), (params, body.return_ty.clone()));
        }
    }
    if callees.is_empty() {
        return;
    }
    for (_, body) in bodies {
        for block in 0..body.blocks.len() {
            lower_call(body, block, &callees, layouts);
        }
        if body.extern_c {
            lower_params(body, layouts);
            lower_return(body, layouts);
        }
    }
}

/// Adds `statements` to the end of `block`, at its terminator's position.
fn append(body: &mut Body, block: usize, statements: Vec<Statement>) {
    if let Some(spans) = body.spans.get_mut(block) {
        let span = spans.terminator.unwrap_or(body.span);
        spans.statements.extend(statements.iter().map(|_| span));
    }
    body.blocks[block].statements.extend(statements);
}

fn lower_call(body: &mut Body, block: usize, callees: &HashMap<String, (Vec<Type>, Type)>, layouts: &TypeLayouts<'_>) {
    let Terminator::Call { target: CallTarget(name), args, destination, resume } = &body.blocks[block].terminator
    else {
        return;
    };
    let Some((params, ret)) = callees.get(name) else { return };
    let (target, mut args, mut destination, mut resume) =
        (CallTarget(name.clone()), args.clone(), destination.clone(), *resume);
    let mut before = Vec::new();
    for (arg, param) in args.iter_mut().zip(params) {
        if let (Some(width), Operand::Copy(place) | Operand::Move(place)) = (layouts.enum_repr_width(param), &*arg) {
            *arg = enum_to_int(&mut body.locals, &mut before, place.clone(), width);
        }
    }
    append(body, block, before);
    if let (Some(width), Some(place)) = (layouts.enum_repr_width(ret), destination.as_mut()) {
        let int = declare(&mut body.locals, Type::Int(width));
        let mut after = Vec::new();
        int_to_enum(&mut body.locals, &mut after, int, ret, std::mem::replace(place, Place::Local(int)));
        let received = BasicBlockId(body.blocks.len() as u32);
        if !body.spans.is_empty() {
            let span = body.terminator_span(block);
            body.spans.push(BlockSpans { statements: vec![span; after.len()], terminator: Some(span) });
        }
        body.blocks.push(BasicBlock { statements: after, terminator: Terminator::Goto(resume) });
        resume = received;
    }
    body.blocks[block].terminator = Terminator::Call { target, args, destination, resume };
}

/// Each enum parameter arrives as an integer and is stored as the enum the
/// rest of the body reads.
fn lower_params(body: &mut Body, layouts: &TypeLayouts<'_>) {
    let mut prologue = Vec::new();
    for index in 0..body.param_count {
        let Some(width) = layouts.enum_repr_width(&body.locals[index].ty) else { continue };
        let param = Local(index as u32);
        let decl = body.locals[index].clone();
        let ty = decl.ty.clone();
        body.locals.push(decl);
        let value = Local(body.locals.len() as u32 - 1);
        body.locals[index] = LocalDecl { name: None, ty: Type::Int(width), mutable: false };
        let map = |local: Local| if local == param { value } else { local };
        for block in &mut body.blocks {
            block.statements.iter_mut().for_each(|statement| map_statement(statement, &map));
            map_terminator(&mut block.terminator, &map);
        }
        int_to_enum(&mut body.locals, &mut prologue, param, &ty, Place::Local(value));
    }
    if let Some(spans) = body.spans.first_mut() {
        spans.statements.splice(0..0, prologue.iter().map(|_| body.span));
    }
    body.blocks[0].statements.splice(0..0, prologue);
}

fn lower_return(body: &mut Body, layouts: &TypeLayouts<'_>) {
    let Some(width) = layouts.enum_repr_width(&body.return_ty) else { return };
    body.return_ty = Type::Int(width);
    for block in 0..body.blocks.len() {
        let Terminator::Return(Operand::Copy(place) | Operand::Move(place)) = &body.blocks[block].terminator else {
            continue;
        };
        let mut statements = Vec::new();
        let value = enum_to_int(&mut body.locals, &mut statements, place.clone(), width);
        append(body, block, statements);
        body.blocks[block].terminator = Terminator::Return(value);
    }
}
