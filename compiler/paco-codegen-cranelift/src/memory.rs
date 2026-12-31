//! Copies and zeroes the bytes of aggregates.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::FunctionBuilder;

use crate::MEMORY;

/// The most bytes copied or zeroed by loads and stores in place; above it,
/// the C library's `memcpy` or `memset` is called.
const INLINE_BYTES: u64 = 128;

pub(crate) fn copy(
    builder: &mut FunctionBuilder,
    config: TargetFrontendConfig,
    source: Value,
    dest: Value,
    offset: i32,
    size: u64,
) {
    let dest = if offset == 0 { dest } else { builder.ins().iadd_imm_s(dest, i64::from(offset)) };
    if size > INLINE_BYTES {
        let size = builder.ins().iconst(types::I64, size as i64);
        builder.call_memcpy(config, dest, source, size);
        return;
    }
    for (ty, at) in pieces(size) {
        let piece = builder.ins().load(ty, MEMORY, source, at);
        builder.ins().store(MEMORY, piece, dest, at);
    }
}

pub(crate) fn zero(builder: &mut FunctionBuilder, config: TargetFrontendConfig, dest: Value, size: u64) {
    if size > INLINE_BYTES {
        let size = builder.ins().iconst(types::I64, size as i64);
        let zero = builder.ins().iconst(types::I8, 0);
        builder.call_memset(config, dest, zero, size);
        return;
    }
    for (ty, at) in pieces(size) {
        let zero = builder.ins().iconst(ty, 0);
        builder.ins().store(MEMORY, zero, dest, at);
    }
}

/// The words, then the bytes, that `size` bytes are made of, and where each is.
fn pieces(size: u64) -> impl Iterator<Item = (types::Type, i32)> {
    let words = size / 8 * 8;
    let words_at = (0..words).step_by(8).map(|at| (types::I64, at as i32));
    words_at.chain((words..size).map(|at| (types::I8, at as i32)))
}
