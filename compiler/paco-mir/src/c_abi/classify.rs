//! How each target's C calling convention passes a struct by value.
//!
//! This is the only place that knows the rules. The documents they come from:
//! the System V AMD64 psABI (section 3.2.3), the Procedure Call Standard for
//! the Arm 64-bit Architecture (section 6), and Microsoft's "x64 calling
//! convention".

use paco_types::{FloatWidth, Type};

use crate::TypeLayouts;

/// A C calling convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CAbi {
    /// System V x86-64: Linux and macOS on Intel.
    SysV,
    /// The Arm 64-bit procedure call standard. Apple packs small arguments
    /// on the stack instead of giving each one eight bytes.
    Aapcs64 { apple: bool },
    /// Windows x64.
    Windows,
}

impl CAbi {
    /// The convention of the target named `triple`.
    pub fn of(triple: &str) -> Self {
        if triple.starts_with("aarch64") || triple.starts_with("arm64") {
            CAbi::Aapcs64 { apple: triple.contains("apple") }
        } else if triple.contains("windows") {
            CAbi::Windows
        } else {
            CAbi::SysV
        }
    }
}

/// A register one piece of a value travels in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiReg {
    /// Eight bytes in an integer register.
    Int,
    /// Four bytes in a float register.
    F32,
    /// Eight bytes in a float register.
    F64,
}

impl AbiReg {
    pub fn size(self) -> u64 {
        match self {
            AbiReg::F32 => 4,
            AbiReg::Int | AbiReg::F64 => 8,
        }
    }
}

/// How one parameter, or the result, crosses the boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassMode {
    /// Split over registers, one piece after the other in memory. The last
    /// piece may reach past the end of the value.
    Direct(Vec<AbiReg>),
    /// The value itself, in the outgoing argument area.
    Stack {
        size: u64,
        align: u64,
        /// The pieces it is written there as. Empty when the convention copies
        /// the value as a block that no register is considered for.
        pieces: Vec<AbiReg>,
        /// The registers of the pieces' class that stay empty because the
        /// value did not fit in them, and that no later parameter may use.
        skipped: usize,
    },
    /// A pointer to a copy the caller made, or to where the caller wants the
    /// result (`sret`). `pointer_on_stack` when no register is left for it.
    Indirect { sret: bool, pointer_on_stack: bool },
}

/// How a whole signature crosses the boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigAbi {
    pub params: Vec<PassMode>,
    pub ret: PassMode,
}

/// A scalar inside a value: where it is, and the float it is, if it is one.
struct Leaf {
    offset: u64,
    float: Option<AbiReg>,
}

fn float_reg(ty: &Type) -> Option<AbiReg> {
    match ty {
        Type::Float(FloatWidth::F32) => Some(AbiReg::F32),
        Type::Float(FloatWidth::F64) => Some(AbiReg::F64),
        _ => None,
    }
}

fn leaves(ty: &Type, offset: u64, layouts: &TypeLayouts<'_>, out: &mut Vec<Leaf>) {
    if let (Some((elem, _)), Some(len)) = (ty.as_array(), ty.array_len()) {
        let stride = layouts.size_of(elem);
        (0..len).for_each(|index| leaves(elem, offset + index as u64 * stride, layouts, out));
    } else if let Type::Struct(name, args) = ty {
        for (field, at) in layouts.struct_fields(name, args) {
            leaves(&field, offset + at, layouts, out);
        }
    } else {
        out.push(Leaf { offset, float: float_reg(ty) });
    }
}

/// The largest value whose fields decide how it is passed: four `f64`.
const MAX_CLASSIFIED: u64 = 32;

/// The registers of a homogeneous float aggregate: one to four members, all
/// `f32` or all `f64`.
fn homogeneous_floats(size: u64, leaves: &[Leaf]) -> Option<Vec<AbiReg>> {
    let base = leaves.first()?.float?;
    let count = size / base.size();
    let same = leaves.iter().all(|leaf| leaf.float == Some(base));
    (same && count <= 4).then(|| vec![base; count as usize])
}

/// One register per eight bytes: a float one when only floats are in them.
fn sysv_pieces(size: u64, leaves: &[Leaf]) -> Vec<AbiReg> {
    (0..size.div_ceil(8))
        .map(|word| {
            let floats = leaves.iter().filter(|leaf| leaf.offset / 8 == word).all(|leaf| leaf.float.is_some());
            if floats { AbiReg::F64 } else { AbiReg::Int }
        })
        .collect()
}

/// The registers the parameters so far have taken.
#[derive(Default)]
struct Used {
    ints: usize,
    floats: usize,
}

impl Used {
    /// Takes a register for a scalar parameter. Whether one was left.
    fn scalar(&mut self, reg: AbiReg, abi: CAbi) -> bool {
        let max_ints = if abi == CAbi::SysV { 6 } else { 8 };
        let (used, max) = if reg == AbiReg::Int { (&mut self.ints, max_ints) } else { (&mut self.floats, 8) };
        let left = *used < max;
        *used += usize::from(left);
        left
    }
}

/// How `params` and `ret` cross a C boundary under `abi`. Every struct among
/// them must be one the type checker accepts there, so none is empty.
///
/// It takes the whole signature because where a parameter goes depends on
/// the registers the ones before it used.
pub fn classify_signature(params: &[Type], ret: &Type, layouts: &TypeLayouts<'_>, abi: CAbi) -> SigAbi {
    let ret = classify_result(ret, layouts, abi);
    let mut used = Used::default();
    // `x8` carries it on AAPCS64, which is not an argument register.
    if matches!(ret, PassMode::Indirect { .. }) && !matches!(abi, CAbi::Aapcs64 { .. }) {
        used.ints = 1;
    }
    let params = params
        .iter()
        .enumerate()
        .map(|(index, ty)| match abi {
            _ if matches!(ty, Type::Unit) => PassMode::Direct(Vec::new()),
            CAbi::SysV => sysv_param(ty, layouts, &mut used),
            CAbi::Aapcs64 { apple } => aapcs64_param(ty, layouts, &mut used, apple),
            // The hidden pointer took the first slot.
            CAbi::Windows => windows_param(ty, layouts, index + used.ints),
        })
        .collect();
    SigAbi { params, ret }
}

fn is_struct(ty: &Type) -> bool {
    matches!(ty, Type::Struct(..))
}

fn scalar_param(ty: &Type, used: &mut Used, abi: CAbi) -> PassMode {
    let reg = float_reg(ty).unwrap_or(AbiReg::Int);
    if used.scalar(reg, abi) {
        PassMode::Direct(vec![reg])
    } else {
        PassMode::Stack { size: reg.size(), align: reg.size(), pieces: vec![reg], skipped: 0 }
    }
}

fn classified(ty: &Type, size: u64, layouts: &TypeLayouts<'_>) -> Vec<Leaf> {
    let mut found = Vec::new();
    if size <= MAX_CLASSIFIED {
        leaves(ty, 0, layouts, &mut found);
    }
    found
}

fn classify_result(ty: &Type, layouts: &TypeLayouts<'_>, abi: CAbi) -> PassMode {
    if matches!(ty, Type::Unit | Type::Never) {
        return PassMode::Direct(Vec::new());
    }
    if !is_struct(ty) {
        return PassMode::Direct(vec![float_reg(ty).unwrap_or(AbiReg::Int)]);
    }
    let size = layouts.size_of(ty);
    let leaves = classified(ty, size, layouts);
    let direct = match abi {
        CAbi::SysV => (size <= 16).then(|| sysv_pieces(size, &leaves)),
        CAbi::Aapcs64 { .. } => homogeneous_floats(size, &leaves)
            .or_else(|| (size <= 16).then(|| vec![AbiReg::Int; size.div_ceil(8) as usize])),
        CAbi::Windows => matches!(size, 1 | 2 | 4 | 8).then(|| vec![AbiReg::Int]),
    };
    direct.map_or(PassMode::Indirect { sret: true, pointer_on_stack: false }, PassMode::Direct)
}

fn sysv_param(ty: &Type, layouts: &TypeLayouts<'_>, used: &mut Used) -> PassMode {
    if !is_struct(ty) {
        return scalar_param(ty, used, CAbi::SysV);
    }
    let (size, align) = layouts.size_align(ty);
    if size <= 16 {
        let pieces = sysv_pieces(size, &classified(ty, size, layouts));
        let ints = pieces.iter().filter(|piece| **piece == AbiReg::Int).count();
        let floats = pieces.len() - ints;
        if used.ints + ints <= 6 && used.floats + floats <= 8 {
            used.ints += ints;
            used.floats += floats;
            return PassMode::Direct(pieces);
        }
    }
    PassMode::Stack { size: size.next_multiple_of(8), align: align.max(8), pieces: Vec::new(), skipped: 0 }
}

fn aapcs64_param(ty: &Type, layouts: &TypeLayouts<'_>, used: &mut Used, apple: bool) -> PassMode {
    let abi = CAbi::Aapcs64 { apple };
    if !is_struct(ty) {
        return scalar_param(ty, used, abi);
    }
    let size = layouts.size_of(ty);
    let floats = homogeneous_floats(size, &classified(ty, size, layouts));
    if floats.is_none() && size > 16 {
        let pointer_on_stack = !used.scalar(AbiReg::Int, abi);
        return PassMode::Indirect { sret: false, pointer_on_stack };
    }
    let pieces = floats.unwrap_or_else(|| vec![AbiReg::Int; size.div_ceil(8) as usize]);
    let taken = if pieces[0] == AbiReg::Int { &mut used.ints } else { &mut used.floats };
    if *taken + pieces.len() <= 8 {
        *taken += pieces.len();
        return PassMode::Direct(pieces);
    }
    let skipped = 8 - *taken;
    *taken = 8;
    if apple && pieces[0] == AbiReg::F32 {
        return PassMode::Stack { size, align: 4, pieces, skipped };
    }
    let words = size.div_ceil(8);
    let word = if pieces[0] == AbiReg::Int { AbiReg::Int } else { AbiReg::F64 };
    PassMode::Stack { size: words * 8, align: 8, pieces: vec![word; words as usize], skipped }
}

fn windows_param(ty: &Type, layouts: &TypeLayouts<'_>, slot: usize) -> PassMode {
    let on_stack = slot >= 4;
    let reg = if is_struct(ty) {
        if !matches!(layouts.size_of(ty), 1 | 2 | 4 | 8) {
            return PassMode::Indirect { sret: false, pointer_on_stack: on_stack };
        }
        AbiReg::Int
    } else {
        float_reg(ty).unwrap_or(AbiReg::Int)
    };
    if on_stack {
        PassMode::Stack { size: 8, align: 8, pieces: vec![reg], skipped: 0 }
    } else {
        PassMode::Direct(vec![reg])
    }
}

/// [`classify_signature`] when a struct is among `params` and `ret`; without
/// one, every value is a scalar and the backends' own lowering is right.
pub fn struct_signature(params: &[Type], ret: &Type, layouts: &TypeLayouts<'_>, abi: CAbi) -> Option<SigAbi> {
    params.iter().chain([ret]).any(is_struct).then(|| classify_signature(params, ret, layouts, abi))
}

impl PassMode {
    /// The empty registers and then the pieces to pass, one parameter each;
    /// `None` when the parameter is an address.
    pub fn pieces(&self) -> Option<(usize, &[AbiReg])> {
        match self {
            PassMode::Direct(pieces) => Some((0, pieces)),
            PassMode::Stack { pieces, skipped, .. } if !pieces.is_empty() => Some((*skipped, pieces)),
            PassMode::Stack { .. } | PassMode::Indirect { .. } => None,
        }
    }

    /// The bytes that every piece together reads or writes.
    pub fn pieces_size(&self) -> u64 {
        self.pieces().map_or(0, |(_, pieces)| pieces.iter().map(|piece| piece.size()).sum())
    }
}
