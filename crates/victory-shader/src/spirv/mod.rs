//! GFX10 / RDNA2 compute shader emitter targeting SPIR-V 1.6 for Vulkan 1.4.
//!
//! Translates decoded GFX10 machine code (`crate::gfx10::decode`) into a
//! validated SPIR-V 1.6 compute module using `PhysicalStorageBuffer64` pointers
//! passed via a 40-byte push-constant block:
//!
//! ```text
//! offset  0: arg0 (u64 BDA -> mapped to user SGPR pair s[0:1])
//! offset  8: arg1 (u64 BDA -> mapped to user SGPR pair s[2:3])
//! offset 16: arg2 (u64 BDA -> mapped to user SGPR pair s[4:5])
//! offset 24: arg3 (u64 BDA -> mapped to user SGPR pair s[6:7])
//! offset 32: count (u32 -> mapped to s8)
//! offset 36: _pad  (u32 -> mapped to s9)
//! ```
//!
//! Initial VGPR `v0` holds `gl_GlobalInvocationID.x`.

pub mod builder;
pub mod graphics;
pub mod ir_bridge;

pub use ir_bridge::{CompiledSpirvProgram, SpirvCompileTarget, compile_compute_with_hw_bvh64};

use std::collections::HashMap;

use crate::ShaderError;
use crate::gfx10::{Fields, NULL, Operand, Valu, decode};
use builder::{
    ADDR_PHYSICAL_STORAGE_BUFFER64, BUILTIN_GLOBAL_INVOCATION_ID, BinOp, CAP_INT64,
    CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES, CAP_SHADER, CmpOp, DEC_BLOCK, DEC_BUILTIN, DEC_OFFSET,
    EXEC_MODEL_GL_COMPUTE, GLSL_FMAX, GLSL_FMIN, GLSL_INVERSE_SQRT, GLSL_SQRT, GLSL_UMIN, Id,
    MEM_GLSL450, ModuleBuilder, STORAGE_INPUT, STORAGE_PHYSICAL_STORAGE_BUFFER,
    STORAGE_PUSH_CONSTANT, UnOp,
};

#[derive(Debug, Clone)]
pub struct SpirvCompute {
    pub words: Vec<u32>,
    pub workgroup_size: [u32; 3],
    pub push_constant_size: u32,
}

impl SpirvCompute {
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `[u32]` has alignment 4 and no padding bytes; reinterpreting
        // it as a byte slice of length `4 * words.len()` is always sound.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.words.len() * 4) }
    }
}

/// Decodes raw GFX10 machine words and emits a SPIR-V 1.6 compute shader.
pub fn emit_compute_from_words(
    gfx10_words: &[u32],
    workgroup_size: [u32; 3],
) -> Result<SpirvCompute, ShaderError> {
    let mut bytes = Vec::with_capacity(gfx10_words.len() * 4);
    for &w in gfx10_words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let insts = decode(&bytes)?;

    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    b.capability(CAP_INT64);
    b.capability(CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES);
    let glsl = b.ext_inst_import("GLSL.std.450");
    b.memory_model(ADDR_PHYSICAL_STORAGE_BUFFER64, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_bool = b.type_bool();
    let ty_u32 = b.type_int(32, 0);
    let ty_i32 = b.type_int(32, 1);
    let ty_u64 = b.type_int(64, 0);
    let ty_f32 = b.type_float(32);
    let ty_v3u32 = b.type_vector(ty_u32, 3);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let ty_ptr_in_v3u32 = b.type_pointer(STORAGE_INPUT, ty_v3u32);
    let ty_pc_struct = b.type_struct(&[ty_u64, ty_u64, ty_u64, ty_u64, ty_u32, ty_u32]);
    b.decorate(ty_pc_struct, DEC_BLOCK, &[]);
    b.member_decorate(ty_pc_struct, 0, DEC_OFFSET, &[0]);
    b.member_decorate(ty_pc_struct, 1, DEC_OFFSET, &[8]);
    b.member_decorate(ty_pc_struct, 2, DEC_OFFSET, &[16]);
    b.member_decorate(ty_pc_struct, 3, DEC_OFFSET, &[24]);
    b.member_decorate(ty_pc_struct, 4, DEC_OFFSET, &[32]);
    b.member_decorate(ty_pc_struct, 5, DEC_OFFSET, &[36]);

    let ty_ptr_pc_struct = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_pc_struct);
    let ty_ptr_pc_u64 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u64);
    let ty_ptr_pc_u32 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u32);
    let ty_ptr_psb_u32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u32);
    let ty_ptr_psb_u64 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u64);

    let var_gid = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
    b.decorate(var_gid, DEC_BUILTIN, &[BUILTIN_GLOBAL_INVOCATION_ID]);
    let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);

    let c_0_u32 = b.const_u32(ty_u32, 0);
    let c_1_u32 = b.const_u32(ty_u32, 1);
    let c_2_u32 = b.const_u32(ty_u32, 2);
    let c_3_u32 = b.const_u32(ty_u32, 3);
    let c_4_u32 = b.const_u32(ty_u32, 4);
    let c_1_0_f32 = b.const_f32(ty_f32, 1.0);
    let c_32_u64 = b.const_u64(ty_u64, 32);

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(EXEC_MODEL_GL_COMPUTE, main_id, "main", &[var_gid, var_pc]);
    b.execution_mode_local_size(
        main_id,
        workgroup_size[0],
        workgroup_size[1],
        workgroup_size[2],
    );

    let gid_vec = b.load(ty_v3u32, var_gid);
    let gid_x = b.composite_extract(ty_u32, gid_vec, 0);
    let vcc = b.cmp(CmpOp::IEq, ty_bool, c_0_u32, c_0_u32);

    // Seed initial SGPRs from push constants (arg0..arg3 -> s[0..8], count -> s8).
    let mut sgprs: HashMap<u8, Id> = HashMap::new();
    let mut sgpr_u64: HashMap<u8, Id> = HashMap::new();
    let member_consts = [c_0_u32, c_1_u32, c_2_u32, c_3_u32];
    for (idx, &mc) in member_consts.iter().enumerate() {
        let base_s = (idx as u8) * 2;
        let ptr = b.access_chain(ty_ptr_pc_u64, var_pc, &[mc]);
        let val64 = b.load(ty_u64, ptr);
        sgpr_u64.insert(base_s, val64);
        let lo = b.uconvert(ty_u32, val64);
        let hi64 = b.binop(BinOp::LShr, ty_u64, val64, c_32_u64);
        let hi = b.uconvert(ty_u32, hi64);
        sgprs.insert(base_s, lo);
        sgprs.insert(base_s + 1, hi);
    }
    let ptr_count = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_4_u32]);
    let count_val = b.load(ty_u32, ptr_count);
    sgprs.insert(8, count_val);

    let mut vgprs: HashMap<u8, Id> = HashMap::new();
    vgprs.insert(0, gid_x);

    let mut emitter = Emitter {
        b: &mut b,
        glsl,
        ty_bool,
        ty_u32,
        ty_i32,
        ty_u64,
        ty_f32,
        ty_ptr_psb_u32,
        ty_ptr_psb_u64,
        c_1_0_f32,
        c_32_u64,
        vcc,
        sgprs,
        sgpr_u64,
        vgprs,
    };

    for inst in &insts {
        let name = inst.name().unwrap_or("");
        let fields = inst.fields(false);
        match fields {
            Fields::Sopp { .. } => match name {
                "s_endpgm" | "s_endpgm_saved" | "s_endpgm_ordered_ps_done" => break,
                "s_nop" | "s_waitcnt" | "s_waitcnt_vscnt" | "s_waitcnt_vmcnt" | "s_clause"
                | "s_barrier" => {}
                _ => {
                    return Err(ShaderError::Unsupported {
                        offset: inst.offset,
                        what: name_static(name),
                    });
                }
            },
            Fields::Sop { dst, src, imm } => {
                emitter.emit_sop(inst.offset, name, dst, &src, imm)?;
            }
            Fields::Smem {
                data,
                base,
                offset,
                soffset,
                ..
            } => {
                emitter.emit_smem(inst.offset, name, data, base, offset, soffset)?;
            }
            Fields::Valu(valu) => {
                emitter.emit_valu(inst.offset, name, &valu)?;
            }
            Fields::Flat {
                dst,
                addr,
                data,
                saddr,
                offset,
                lds,
                ..
            } => {
                if lds {
                    return Err(ShaderError::Unsupported {
                        offset: inst.offset,
                        what: "flat/global lds",
                    });
                }
                emitter.emit_global(inst.offset, name, dst, addr, data, saddr, offset)?;
            }
            _ => {
                return Err(ShaderError::Unsupported {
                    offset: inst.offset,
                    what: name_static(name),
                });
            }
        }
    }

    b.end_function();

    Ok(SpirvCompute {
        words: b.finish(),
        workgroup_size,
        push_constant_size: 40,
    })
}

struct Emitter<'a> {
    b: &'a mut ModuleBuilder,
    glsl: Id,
    ty_bool: Id,
    ty_u32: Id,
    ty_i32: Id,
    ty_u64: Id,
    ty_f32: Id,
    ty_ptr_psb_u32: Id,
    ty_ptr_psb_u64: Id,
    c_1_0_f32: Id,
    c_32_u64: Id,
    vcc: Id,
    sgprs: HashMap<u8, Id>,
    sgpr_u64: HashMap<u8, Id>,
    vgprs: HashMap<u8, Id>,
}

impl<'a> Emitter<'a> {
    fn read_u32(&mut self, offset: usize, op: Operand) -> Result<Id, ShaderError> {
        match op {
            Operand::Const(code) => {
                let bits = decode_inline_const(offset, code)?;
                Ok(self.b.const_u32(self.ty_u32, bits))
            }
            Operand::Literal(lit) => Ok(self.b.const_u32(self.ty_u32, lit)),
            Operand::Scalar { code, .. } => {
                if code == NULL {
                    return Ok(self.b.const_u32(self.ty_u32, 0));
                }
                Ok(self
                    .sgprs
                    .get(&code)
                    .copied()
                    .unwrap_or_else(|| self.b.const_u32(self.ty_u32, 0)))
            }
            Operand::Vector { reg, .. } => Ok(self
                .vgprs
                .get(&reg)
                .copied()
                .unwrap_or_else(|| self.b.const_u32(self.ty_u32, 0))),
            Operand::Attr { .. } => Err(ShaderError::Unsupported {
                offset,
                what: "attribute operand in compute",
            }),
        }
    }

    fn read_f32(&mut self, offset: usize, op: Operand, abs: bool, neg: bool) -> Result<Id, ShaderError> {
        let bits = self.read_u32(offset, op)?;
        let mut val = self.b.bitcast(self.ty_f32, bits);
        if abs {
            let mask = self.b.const_u32(self.ty_u32, 0x7FFF_FFFF);
            let cleared = self.b.binop(BinOp::And, self.ty_u32, bits, mask);
            val = self.b.bitcast(self.ty_f32, cleared);
        }
        if neg {
            val = self.b.unop(UnOp::FNeg, self.ty_f32, val);
        }
        Ok(val)
    }

    fn read_u64(&mut self, offset: usize, op: Operand) -> Result<Id, ShaderError> {
        match op {
            Operand::Scalar { code, .. } => {
                if code == NULL {
                    return Ok(self.b.const_u64(self.ty_u64, 0));
                }
                if let Some(&id) = self.sgpr_u64.get(&code) {
                    return Ok(id);
                }
                let lo = self.read_u32(offset, Operand::Scalar { code, dwords: 1 })?;
                let hi = self.read_u32(
                    offset,
                    Operand::Scalar {
                        code: code.saturating_add(1),
                        dwords: 1,
                    },
                )?;
                Ok(self.pack_u64(lo, hi))
            }
            Operand::Vector { reg, .. } => {
                let lo = self.read_u32(offset, Operand::Vector { reg, dwords: 1 })?;
                let hi = self.read_u32(
                    offset,
                    Operand::Vector {
                        reg: reg.saturating_add(1),
                        dwords: 1,
                    },
                )?;
                Ok(self.pack_u64(lo, hi))
            }
            Operand::Const(_) | Operand::Literal(_) => {
                let lo = self.read_u32(offset, op)?;
                Ok(self.b.uconvert(self.ty_u64, lo))
            }
            Operand::Attr { .. } => Err(ShaderError::Unsupported {
                offset,
                what: "attribute 64-bit operand",
            }),
        }
    }

    fn pack_u64(&mut self, lo: Id, hi: Id) -> Id {
        let lo64 = self.b.uconvert(self.ty_u64, lo);
        let hi64 = self.b.uconvert(self.ty_u64, hi);
        let shifted = self.b.binop(BinOp::Shl, self.ty_u64, hi64, self.c_32_u64);
        self.b.binop(BinOp::Or, self.ty_u64, lo64, shifted)
    }

    fn write_u32(&mut self, offset: usize, dst: Operand, val: Id) -> Result<(), ShaderError> {
        match dst {
            Operand::Scalar { code, .. } => {
                if code != NULL {
                    self.sgprs.insert(code, val);
                }
                Ok(())
            }
            Operand::Vector { reg, .. } => {
                self.vgprs.insert(reg, val);
                Ok(())
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: "non-register destination",
            }),
        }
    }

    fn write_u64(&mut self, offset: usize, dst: Operand, val64: Id) -> Result<(), ShaderError> {
        match dst {
            Operand::Scalar { code, .. } => {
                if code != NULL {
                    self.sgpr_u64.insert(code, val64);
                    let lo = self.b.uconvert(self.ty_u32, val64);
                    let hi64 = self.b.binop(BinOp::LShr, self.ty_u64, val64, self.c_32_u64);
                    let hi = self.b.uconvert(self.ty_u32, hi64);
                    self.sgprs.insert(code, lo);
                    self.sgprs.insert(code.saturating_add(1), hi);
                }
                Ok(())
            }
            Operand::Vector { reg, .. } => {
                let lo = self.b.uconvert(self.ty_u32, val64);
                let hi64 = self.b.binop(BinOp::LShr, self.ty_u64, val64, self.c_32_u64);
                let hi = self.b.uconvert(self.ty_u32, hi64);
                self.vgprs.insert(reg, lo);
                self.vgprs.insert(reg.saturating_add(1), hi);
                Ok(())
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: "non-register 64-bit destination",
            }),
        }
    }

    fn write_f32(&mut self, offset: usize, dst: Operand, val: Id) -> Result<(), ShaderError> {
        let bits = self.b.bitcast(self.ty_u32, val);
        self.write_u32(offset, dst, bits)
    }

    fn emit_sop(
        &mut self,
        offset: usize,
        name: &str,
        dst: Option<Operand>,
        src: &[Operand],
        imm: Option<u16>,
    ) -> Result<(), ShaderError> {
        if name.starts_with("s_waitcnt") || name == "s_nop" {
            return Ok(());
        }
        let Some(dst) = dst else {
            return Ok(());
        };
        match name {
            "s_mov_b32" => {
                let v = self.read_u32(offset, src[0])?;
                self.write_u32(offset, dst, v)
            }
            "s_movk_i32" => {
                let s = i32::from(imm.unwrap_or(0) as i16) as u32;
                let v = self.b.const_u32(self.ty_u32, s);
                self.write_u32(offset, dst, v)
            }
            "s_add_u32" | "s_add_i32" => {
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::IAdd, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "s_sub_u32" | "s_sub_i32" => {
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::ISub, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "s_mul_i32" => {
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::IMul, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "s_lshl_b32" => {
                let a = self.read_u32(offset, src[0])?;
                let s = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::Shl, self.ty_u32, a, s);
                self.write_u32(offset, dst, r)
            }
            "s_lshr_b32" => {
                let a = self.read_u32(offset, src[0])?;
                let s = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::LShr, self.ty_u32, a, s);
                self.write_u32(offset, dst, r)
            }
            "s_and_b32" => {
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::And, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "s_or_b32" => {
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.binop(BinOp::Or, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }

    fn emit_smem(
        &mut self,
        offset: usize,
        name: &str,
        data: Option<Operand>,
        base: Operand,
        imm_offset: i32,
        soffset: Operand,
    ) -> Result<(), ShaderError> {
        let Some(dst) = data else {
            return Ok(());
        };
        let base64 = self.read_u64(offset, base)?;
        let soff32 = self.read_u32(offset, soffset)?;
        let soff64 = self.b.uconvert(self.ty_u64, soff32);
        let imm_s = self.b.const_u32(self.ty_u32, imm_offset as u32);
        let imm_i32 = self.b.bitcast(self.ty_i32, imm_s);
        let imm64 = self.b.sconvert(self.ty_u64, imm_i32);
        let addr1 = self.b.binop(BinOp::IAdd, self.ty_u64, base64, soff64);
        let addr = self.b.binop(BinOp::IAdd, self.ty_u64, addr1, imm64);
        match name {
            "s_load_dword" => {
                let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, addr);
                let val = self.b.load_aligned(self.ty_u32, ptr, 4);
                self.write_u32(offset, dst, val)
            }
            "s_load_dwordx2" => {
                let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u64, addr);
                let val = self.b.load_aligned(self.ty_u64, ptr, 8);
                self.write_u64(offset, dst, val)
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }

    fn emit_valu(&mut self, offset: usize, name: &str, v: &Valu) -> Result<(), ShaderError> {
        if matches!(name, "v_nop" | "v_pipeflush" | "v_clrexcp") {
            return Ok(());
        }
        if name == "v_cmp_lt_u32" {
            let a = self.read_u32(offset, v.src[0])?;
            let b = self.read_u32(offset, v.src[1])?;
            self.vcc = self.b.cmp(CmpOp::ULt, self.ty_bool, a, b);
            return Ok(());
        }
        let Some(dst) = v.dst else {
            return Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            });
        };
        let abs = |i: usize| (v.abs >> i) & 1 != 0;
        let neg = |i: usize| (v.neg >> i) & 1 != 0;
        match name {
            "v_cndmask_b32" => {
                let f_val = self.read_u32(offset, v.src[0])?;
                let t_val = self.read_u32(offset, v.src[1])?;
                let r = self.b.select(self.ty_u32, self.vcc, t_val, f_val);
                self.write_u32(offset, dst, r)
            }
            "v_mov_b32" => {
                let val = self.read_u32(offset, v.src[0])?;
                self.write_u32(offset, dst, val)
            }
            "v_lshlrev_b32" => {
                let sh = self.read_u32(offset, v.src[0])?;
                let x = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::Shl, self.ty_u32, x, sh);
                self.write_u32(offset, dst, r)
            }
            "v_lshrrev_b32" => {
                let sh = self.read_u32(offset, v.src[0])?;
                let x = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::LShr, self.ty_u32, x, sh);
                self.write_u32(offset, dst, r)
            }
            "v_ashrrev_i32" => {
                let sh = self.read_u32(offset, v.src[0])?;
                let x = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::AShr, self.ty_u32, x, sh);
                self.write_u32(offset, dst, r)
            }
            "v_add_nc_u32" | "v_add_u32" | "v_add_co_u32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::IAdd, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_sub_nc_u32" | "v_sub_u32" | "v_sub_co_u32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::ISub, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_subrev_nc_u32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::ISub, self.ty_u32, b, a);
                self.write_u32(offset, dst, r)
            }
            "v_mul_lo_u32" | "v_mul_i32_i24" | "v_mul_u32_u24" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::IMul, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_and_b32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::And, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_or_b32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::Or, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_xor_b32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::Xor, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_not_b32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let r = self.b.unop(UnOp::BitNot, self.ty_u32, a);
                self.write_u32(offset, dst, r)
            }
            "v_add_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.binop(BinOp::FAdd, self.ty_f32, a, b);
                self.write_f32(offset, dst, r)
            }
            "v_sub_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.binop(BinOp::FSub, self.ty_f32, a, b);
                self.write_f32(offset, dst, r)
            }
            "v_subrev_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.binop(BinOp::FSub, self.ty_f32, b, a);
                self.write_f32(offset, dst, r)
            }
            "v_mul_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.binop(BinOp::FMul, self.ty_f32, a, b);
                self.write_f32(offset, dst, r)
            }
            "v_min_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMIN, &[a, b]);
                self.write_f32(offset, dst, r)
            }
            "v_max_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMAX, &[a, b]);
                self.write_f32(offset, dst, r)
            }
            "v_rcp_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let r = self.b.binop(BinOp::FDiv, self.ty_f32, self.c_1_0_f32, a);
                self.write_f32(offset, dst, r)
            }
            "v_rsq_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let r = self
                    .b
                    .ext_inst(self.ty_f32, self.glsl, GLSL_INVERSE_SQRT, &[a]);
                self.write_f32(offset, dst, r)
            }
            "v_sqrt_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_SQRT, &[a]);
                self.write_f32(offset, dst, r)
            }
            "v_fma_f32" | "v_mad_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let c = self.read_f32(offset, v.src[2], abs(2), neg(2))?;
                let p = self.b.binop(BinOp::FMul, self.ty_f32, a, b);
                let r = self.b.binop(BinOp::FAdd, self.ty_f32, p, c);
                self.write_f32(offset, dst, r)
            }
            "v_fmac_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let c = self.read_f32(offset, dst, false, false)?;
                let p = self.b.binop(BinOp::FMul, self.ty_f32, a, b);
                let r = self.b.binop(BinOp::FAdd, self.ty_f32, p, c);
                self.write_f32(offset, dst, r)
            }
            "v_fmac_legacy_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let c = self.read_f32(offset, dst, false, false)?;
                let p = self.b.binop(BinOp::FMul, self.ty_f32, a, b);
                let r = self.b.binop(BinOp::FAdd, self.ty_f32, p, c);
                self.write_f32(offset, dst, r)
            }
            "v_cvt_f32_u32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let r = self.b.convert_u_to_f(self.ty_f32, a);
                self.write_f32(offset, dst, r)
            }
            "v_cvt_f32_i32" => {
                let bits = self.read_u32(offset, v.src[0])?;
                let si = self.b.bitcast(self.ty_i32, bits);
                let r = self.b.convert_s_to_f(self.ty_f32, si);
                self.write_f32(offset, dst, r)
            }
            "v_cvt_u32_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let r = self.b.convert_f_to_u(self.ty_u32, a);
                self.write_u32(offset, dst, r)
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_global(
        &mut self,
        offset: usize,
        name: &str,
        dst: Option<Operand>,
        addr: Option<Operand>,
        data: Option<Operand>,
        saddr: Option<Operand>,
        imm_offset: i16,
    ) -> Result<(), ShaderError> {
        let Some(addr_op) = addr else {
            return Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            });
        };
        let has_saddr = matches!(saddr, Some(Operand::Scalar { code, .. }) if code != NULL);
        let base_addr = if has_saddr {
            let s64 = self.read_u64(offset, saddr.unwrap())?;
            let v32 = self.read_u32(offset, addr_op)?;
            let v64 = self.b.uconvert(self.ty_u64, v32);
            self.b.binop(BinOp::IAdd, self.ty_u64, s64, v64)
        } else {
            self.read_u64(offset, addr_op)?
        };
        let eff_addr = if imm_offset != 0 {
            let imm_u = self.b.const_u32(self.ty_u32, i32::from(imm_offset) as u32);
            let imm_i = self.b.bitcast(self.ty_i32, imm_u);
            let imm64 = self.b.sconvert(self.ty_u64, imm_i);
            self.b.binop(BinOp::IAdd, self.ty_u64, base_addr, imm64)
        } else {
            base_addr
        };

        match name {
            "global_load_dword" => {
                let dst = dst.ok_or(ShaderError::Unsupported {
                    offset,
                    what: "global_load_dword without dst",
                })?;
                let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, eff_addr);
                let val = self.b.load_aligned(self.ty_u32, ptr, 4);
                self.write_u32(offset, dst, val)
            }
            "global_load_dwordx2" | "global_load_dwordx4" => {
                let Operand::Vector { reg, .. } = dst.ok_or(ShaderError::Unsupported {
                    offset,
                    what: "global_load without dst",
                })?
                else {
                    return Err(ShaderError::Unsupported {
                        offset,
                        what: "non-vgpr global_load dst",
                    });
                };
                let count = if name.ends_with("x4") { 4u8 } else { 2u8 };
                for i in 0..count {
                    let off = self.b.const_u64(self.ty_u64, u64::from(i) * 4);
                    let lane_addr = self.b.binop(BinOp::IAdd, self.ty_u64, eff_addr, off);
                    let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, lane_addr);
                    let val = self.b.load_aligned(self.ty_u32, ptr, 4);
                    self.write_u32(
                        offset,
                        Operand::Vector {
                            reg: reg.saturating_add(i),
                            dwords: 1,
                        },
                        val,
                    )?;
                }
                Ok(())
            }
            "global_store_dword" => {
                let data_op = data.ok_or(ShaderError::Unsupported {
                    offset,
                    what: "global_store_dword without data",
                })?;
                let val = self.read_u32(offset, data_op)?;
                let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, eff_addr);
                self.b.store_aligned(ptr, val, 4);
                Ok(())
            }
            "global_store_dwordx2" | "global_store_dwordx4" => {
                let Operand::Vector { reg, .. } = data.ok_or(ShaderError::Unsupported {
                    offset,
                    what: "global_store without data",
                })?
                else {
                    return Err(ShaderError::Unsupported {
                        offset,
                        what: "non-vgpr global_store data",
                    });
                };
                let count = if name.ends_with("x4") { 4u8 } else { 2u8 };
                for i in 0..count {
                    let off = self.b.const_u64(self.ty_u64, u64::from(i) * 4);
                    let lane_addr = self.b.binop(BinOp::IAdd, self.ty_u64, eff_addr, off);
                    let val = self.read_u32(
                        offset,
                        Operand::Vector {
                            reg: reg.saturating_add(i),
                            dwords: 1,
                        },
                    )?;
                    let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, lane_addr);
                    self.b.store_aligned(ptr, val, 4);
                }
                Ok(())
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }
}

fn decode_inline_const(offset: usize, code: u8) -> Result<u32, ShaderError> {
    match code {
        128..=192 => Ok(u32::from(code - 128)),
        193..=208 => Ok((-i32::from(code - 192)) as u32),
        240 => Ok(0.5_f32.to_bits()),
        241 => Ok((-0.5_f32).to_bits()),
        242 => Ok(1.0_f32.to_bits()),
        243 => Ok((-1.0_f32).to_bits()),
        244 => Ok(2.0_f32.to_bits()),
        245 => Ok((-2.0_f32).to_bits()),
        246 => Ok(4.0_f32.to_bits()),
        247 => Ok((-4.0_f32).to_bits()),
        248 => Ok(0x3E22_F983), // 1 / (2 * PI)
        _ => Err(ShaderError::Unsupported {
            offset,
            what: "special inline constant",
        }),
    }
}

fn name_static(name: &str) -> &'static str {
    match name {
        "" => "unknown gfx10 opcode",
        other => Box::leak(other.to_string().into_boxed_str()),
    }
}

/// Real GFX10 / RDNA2 compute kernel (`x * 2.0 + 1.0`) for testing & validation:
/// - `v_lshlrev_b32 v1, 2, v0`
/// - `global_load_dword v2, v1, s[0:1]`
/// - `v_fma_f32 v2, v2, 2.0, 1.0`
/// - `global_store_dword v1, v2, s[2:3]`
/// - `s_endpgm`
pub fn sample_fma_gfx10_words() -> Vec<u32> {
    vec![
        // VOP2 v_lshlrev_b32 (op=0x1a): w0 = (0x1a<<25) | (vdst=1<<17) | (vsrc1=0<<9) | src0=130 (const 2)
        (0x1Au32 << 25) | (1 << 17) | (0 << 9) | 130,
        // GLOBAL global_load_dword (enc=0b110111 << 26, seg=2 << 14, op=0x0c << 18)
        // w0 = (0x37<<26) | (0x0c<<18) | (2<<14)
        // w1 = (vdst=2<<24) | (saddr=0<<16) | (vaddr=1)
        (0x37u32 << 26) | (0x0Cu32 << 18) | (2u32 << 14),
        (2u32 << 24) | (0u32 << 16) | 1,
        // VOP3 v_fma_f32 (enc=0b110101 << 26, op=0x14b << 16): vdst=2, src0=v2(258), src1=2.0(244), src2=1.0(242)
        (0x35u32 << 26) | (0x14Bu32 << 16) | 2,
        258 | (244u32 << 9) | (242u32 << 18),
        // GLOBAL global_store_dword (enc=0x37<<26, op=0x1c<<18, seg=2<<14)
        // w1 = (saddr=2<<16) | (data=2<<8) | (vaddr=1)
        (0x37u32 << 26) | (0x1Cu32 << 18) | (2u32 << 14),
        (2u32 << 16) | (2u32 << 8) | 1,
        // SOPP s_endpgm (0xbf81_0000)
        0xBF81_0000,
    ]
}

/// Emits a SPIR-V 1.6 compute module exercising patched Mesa's `RADV.bvh64` hardware
/// ray-tracing instruction (`nir_bvh64_intersect_ray_amd` -> `image_bvh64_intersect_ray`):
/// - `arg0`: input BDA array of 12 `u32` words per ray `[node_lo, node_hi, tmax_bits, orig.xyz, dir.xyz, inv.xyz]`
/// - `arg1`: output BDA array of 4 `u32` words per ray
/// - `arg2`: BVH base virtual address (`u64`)
/// - `arg3`: descriptor flags (`lo = dword1_flags`, `hi = dword3_flags`)
/// - `count`: ray count (`gl_GlobalInvocationID.x < count`)
pub fn emit_bvh64_test_compute(workgroup_size: [u32; 3]) -> SpirvCompute {
    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    b.capability(CAP_INT64);
    b.capability(CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES);
    let _glsl = b.ext_inst_import("GLSL.std.450");
    let radv_bvh64 = b.ext_inst_import("RADV.bvh64");
    b.memory_model(ADDR_PHYSICAL_STORAGE_BUFFER64, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_bool = b.type_bool();
    let ty_u32 = b.type_int(32, 0);
    let ty_u64 = b.type_int(64, 0);
    let ty_f32 = b.type_float(32);
    let ty_v2u32 = b.type_vector(ty_u32, 2);
    let ty_v3u32 = b.type_vector(ty_u32, 3);
    let ty_v4u32 = b.type_vector(ty_u32, 4);
    let ty_v3f32 = b.type_vector(ty_f32, 3);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let ty_ptr_in_v3u32 = b.type_pointer(STORAGE_INPUT, ty_v3u32);
    let ty_pc_struct = b.type_struct(&[ty_u64, ty_u64, ty_u64, ty_u64, ty_u32, ty_u32]);
    b.decorate(ty_pc_struct, DEC_BLOCK, &[]);
    b.member_decorate(ty_pc_struct, 0, DEC_OFFSET, &[0]);
    b.member_decorate(ty_pc_struct, 1, DEC_OFFSET, &[8]);
    b.member_decorate(ty_pc_struct, 2, DEC_OFFSET, &[16]);
    b.member_decorate(ty_pc_struct, 3, DEC_OFFSET, &[24]);
    b.member_decorate(ty_pc_struct, 4, DEC_OFFSET, &[32]);
    b.member_decorate(ty_pc_struct, 5, DEC_OFFSET, &[36]);

    let ty_ptr_pc_struct = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_pc_struct);
    let ty_ptr_pc_u64 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u64);
    let ty_ptr_pc_u32 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u32);
    let ty_ptr_psb_u32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u32);

    let var_gid = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
    b.decorate(var_gid, DEC_BUILTIN, &[BUILTIN_GLOBAL_INVOCATION_ID]);
    let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);

    let c_0_u32 = b.const_u32(ty_u32, 0);
    let c_1_u32 = b.const_u32(ty_u32, 1);
    let c_2_u32 = b.const_u32(ty_u32, 2);
    let c_3_u32 = b.const_u32(ty_u32, 3);
    let c_4_u32 = b.const_u32(ty_u32, 4);
    let c_ff_u32 = b.const_u32(ty_u32, 0xff);
    let c_all_u32 = b.const_u32(ty_u32, 0xffff_ffff);
    let c_8_u64 = b.const_u64(ty_u64, 8);
    let c_16_u64 = b.const_u64(ty_u64, 16);
    let c_32_u64 = b.const_u64(ty_u64, 32);
    let c_40_u64 = b.const_u64(ty_u64, 40);
    let c_48_u64 = b.const_u64(ty_u64, 48);

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(EXEC_MODEL_GL_COMPUTE, main_id, "main", &[var_gid, var_pc]);
    b.execution_mode_local_size(
        main_id,
        workgroup_size[0],
        workgroup_size[1],
        workgroup_size[2],
    );

    let gid_vec = b.load(ty_v3u32, var_gid);
    let gid_x = b.composite_extract(ty_u32, gid_vec, 0);
    let ptr_count = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_4_u32]);
    let count = b.load(ty_u32, ptr_count);

    let in_bounds = b.cmp(CmpOp::ULt, ty_bool, gid_x, count);
    let then_blk = b.alloc_id();
    let merge_blk = b.alloc_id();
    b.selection_merge(merge_blk, 0);
    b.branch_conditional(in_bounds, then_blk, merge_blk);
    b.block(then_blk);

    let p0 = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_0_u32]);
    let arg0 = b.load(ty_u64, p0);
    let p1 = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_1_u32]);
    let arg1 = b.load(ty_u64, p1);
    let p2 = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_2_u32]);
    let bvh_base = b.load(ty_u64, p2);
    let p3 = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_3_u32]);
    let desc_flags = b.load(ty_u64, p3);

    // Build 4-dword BVH descriptor from `bvh_base` + `desc_flags` (lo -> w1, hi -> w3).
    let base_shr8 = b.binop(BinOp::LShr, ty_u64, bvh_base, c_8_u64);
    let desc_w0 = b.uconvert(ty_u32, base_shr8);
    let base_shr40 = b.binop(BinOp::LShr, ty_u64, bvh_base, c_40_u64);
    let base_hi = b.uconvert(ty_u32, base_shr40);
    let base_hi8 = b.binop(BinOp::And, ty_u32, base_hi, c_ff_u32);
    let w1_flags = b.uconvert(ty_u32, desc_flags);
    let desc_w1 = b.binop(BinOp::Or, ty_u32, base_hi8, w1_flags);
    let flags_shr32 = b.binop(BinOp::LShr, ty_u64, desc_flags, c_32_u64);
    let desc_w3 = b.uconvert(ty_u32, flags_shr32);
    let desc = b.composite_construct(ty_v4u32, &[desc_w0, desc_w1, c_all_u32, desc_w3]);

    // Load 12 input dwords starting at arg0 + gid_x * 48.
    let gid_u64 = b.uconvert(ty_u64, gid_x);
    let in_off = b.binop(BinOp::IMul, ty_u64, gid_u64, c_48_u64);
    let in_base = b.binop(BinOp::IAdd, ty_u64, arg0, in_off);
    let mut in_words = [0u32; 12];
    for (idx, slot) in in_words.iter_mut().enumerate() {
        let byte_off = b.const_u64(ty_u64, (idx * 4) as u64);
        let addr = b.binop(BinOp::IAdd, ty_u64, in_base, byte_off);
        let ptr = b.convert_u_to_ptr(ty_ptr_psb_u32, addr);
        *slot = b.load_aligned(ty_u32, ptr, 4);
    }

    let node_ptr = b.composite_construct(ty_v2u32, &[in_words[0], in_words[1]]);
    let tmax = b.bitcast(ty_f32, in_words[2]);
    let ox = b.bitcast(ty_f32, in_words[3]);
    let oy = b.bitcast(ty_f32, in_words[4]);
    let oz = b.bitcast(ty_f32, in_words[5]);
    let dx = b.bitcast(ty_f32, in_words[6]);
    let dy = b.bitcast(ty_f32, in_words[7]);
    let dz = b.bitcast(ty_f32, in_words[8]);
    let ix = b.bitcast(ty_f32, in_words[9]);
    let iy = b.bitcast(ty_f32, in_words[10]);
    let iz = b.bitcast(ty_f32, in_words[11]);

    let origin = b.composite_construct(ty_v3f32, &[ox, oy, oz]);
    let dir = b.composite_construct(ty_v3f32, &[dx, dy, dz]);
    let inv_dir = b.composite_construct(ty_v3f32, &[ix, iy, iz]);

    let result = b.ext_inst_radv_bvh64(
        radv_bvh64, ty_v4u32, desc, node_ptr, tmax, origin, dir, inv_dir,
    );

    let out_off = b.binop(BinOp::IMul, ty_u64, gid_u64, c_16_u64);
    let out_base = b.binop(BinOp::IAdd, ty_u64, arg1, out_off);
    for comp in 0..4u32 {
        let val = b.composite_extract(ty_u32, result, comp);
        let byte_off = b.const_u64(ty_u64, u64::from(comp * 4));
        let addr = b.binop(BinOp::IAdd, ty_u64, out_base, byte_off);
        let ptr = b.convert_u_to_ptr(ty_ptr_psb_u32, addr);
        b.store_aligned(ptr, val, 4);
    }

    b.branch(merge_blk);
    b.block(merge_blk);
    b.end_function();

    SpirvCompute {
        words: b.finish(),
        workgroup_size,
        push_constant_size: 40,
    }
}

/// Emits a native SPIR-V 1.6 compute kernel that clamps 4-dword indirect argument
/// records (`args_bda` = `arg0`) element-wise against per-job unsigned caps
/// (`limits_bda` = `arg1`) for `count` jobs (`gid.x < count`).
pub fn emit_indirect_clamp_compute(workgroup_size: [u32; 3]) -> SpirvCompute {
    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    b.capability(CAP_INT64);
    b.capability(CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES);
    let glsl = b.ext_inst_import("GLSL.std.450");
    b.memory_model(ADDR_PHYSICAL_STORAGE_BUFFER64, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_bool = b.type_bool();
    let ty_u32 = b.type_int(32, 0);
    let ty_u64 = b.type_int(64, 0);
    let ty_v3u32 = b.type_vector(ty_u32, 3);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let ty_ptr_in_v3u32 = b.type_pointer(STORAGE_INPUT, ty_v3u32);
    let ty_pc_struct = b.type_struct(&[ty_u64, ty_u64, ty_u64, ty_u64, ty_u32, ty_u32]);
    b.decorate(ty_pc_struct, DEC_BLOCK, &[]);
    for idx in 0..4u32 {
        b.member_decorate(ty_pc_struct, idx, DEC_OFFSET, &[idx * 8]);
    }
    b.member_decorate(ty_pc_struct, 4, DEC_OFFSET, &[32]);
    b.member_decorate(ty_pc_struct, 5, DEC_OFFSET, &[36]);

    let ty_ptr_pc_struct = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_pc_struct);
    let ty_ptr_pc_u64 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u64);
    let ty_ptr_pc_u32 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u32);
    let ty_ptr_psb_u32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u32);

    let var_gid = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
    b.decorate(var_gid, DEC_BUILTIN, &[BUILTIN_GLOBAL_INVOCATION_ID]);
    let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);

    let c_0_u32 = b.const_u32(ty_u32, 0);
    let c_1_u32 = b.const_u32(ty_u32, 1);
    let c_4_u32 = b.const_u32(ty_u32, 4);
    let c_16_u64 = b.const_u64(ty_u64, 16);

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(EXEC_MODEL_GL_COMPUTE, main_id, "main", &[var_gid, var_pc]);
    b.execution_mode_local_size(
        main_id,
        workgroup_size[0],
        workgroup_size[1],
        workgroup_size[2],
    );

    let gid_vec = b.load(ty_v3u32, var_gid);
    let gid_x = b.composite_extract(ty_u32, gid_vec, 0);
    let ptr_count = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_4_u32]);
    let count = b.load(ty_u32, ptr_count);

    let in_bounds = b.cmp(CmpOp::ULt, ty_bool, gid_x, count);
    let then_blk = b.alloc_id();
    let merge_blk = b.alloc_id();
    b.selection_merge(merge_blk, 0);
    b.branch_conditional(in_bounds, then_blk, merge_blk);
    b.block(then_blk);

    let p0 = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_0_u32]);
    let args_base = b.load(ty_u64, p0);
    let p1 = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_1_u32]);
    let limits_base = b.load(ty_u64, p1);

    let gid_u64 = b.uconvert(ty_u64, gid_x);
    let job_off = b.binop(BinOp::IMul, ty_u64, gid_u64, c_16_u64);
    let args_job = b.binop(BinOp::IAdd, ty_u64, args_base, job_off);
    let limits_job = b.binop(BinOp::IAdd, ty_u64, limits_base, job_off);

    for word_idx in 0..4u64 {
        let byte_off = b.const_u64(ty_u64, word_idx * 4);
        let arg_addr = b.binop(BinOp::IAdd, ty_u64, args_job, byte_off);
        let lim_addr = b.binop(BinOp::IAdd, ty_u64, limits_job, byte_off);
        let arg_ptr = b.convert_u_to_ptr(ty_ptr_psb_u32, arg_addr);
        let lim_ptr = b.convert_u_to_ptr(ty_ptr_psb_u32, lim_addr);
        let val = b.load_aligned(ty_u32, arg_ptr, 4);
        let cap = b.load_aligned(ty_u32, lim_ptr, 4);
        let clamped = b.ext_inst(ty_u32, glsl, GLSL_UMIN, &[val, cap]);
        b.store_aligned(arg_ptr, clamped, 4);
    }

    b.branch(merge_blk);
    b.block(merge_blk);
    b.end_function();

    SpirvCompute {
        words: b.finish(),
        workgroup_size,
        push_constant_size: 40,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    pub(super) fn validate_spirv_bytes(bytes: &[u8]) {
        let mut child = Command::new("spirv-val")
            .args(["--target-env", "vulkan1.4", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spirv-val should be available in PATH inside nix-shell");
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(bytes)
            .expect("write spirv bytes");
        let output = child.wait_with_output().expect("wait spirv-val");
        if !output.status.success() {
            panic!(
                "spirv-val failed ({}):\nstdout: {}\nstderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn spirv_emitter_validates_with_spirv_val() {
        let words = sample_fma_gfx10_words();
        let spv = emit_compute_from_words(&words, [64, 1, 1]).expect("emit spir-v");
        assert!(spv.words.len() > 20);
        assert_eq!(spv.words[0], builder::SPIRV_MAGIC);
        assert_eq!(spv.words[1], builder::SPIRV_VERSION_1_6);
        validate_spirv_bytes(spv.as_bytes());
    }

    #[test]
    fn indirect_clamp_compute_validates_with_spirv_val() {
        let spv = emit_indirect_clamp_compute([64, 1, 1]);
        assert_eq!(spv.words[0], builder::SPIRV_MAGIC);
        assert_eq!(spv.words[1], builder::SPIRV_VERSION_1_6);
        validate_spirv_bytes(spv.as_bytes());
    }
}
