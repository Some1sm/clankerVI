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

pub use graphics::{
    GraphicsStage, SpirvGraphicsShader, emit_bda_vertex_shader,
    emit_bindless_textured_fragment_shader, emit_graphics_from_ir, emit_graphics_from_words,
    emit_passthrough_fragment_shader, emit_textured_bda_vertex_shader,
};
pub use ir_bridge::{
    CompiledSpirvProgram, DirectVkbackCompute, SpirvCompileTarget, compile_compute_with_hw_bvh64,
    try_compile_direct_spirv_compute, try_compile_direct_spirv_compute_vkback,
    try_compile_direct_spirv_compute_vkd3d, try_compile_direct_vkback_container,
};

use std::collections::HashMap;

use crate::ShaderError;
use crate::gfx10::{Fields, NULL, Operand, Valu, decode};
use builder::{
    ADDR_PHYSICAL_STORAGE_BUFFER64, AtomicOp, BUILTIN_GLOBAL_INVOCATION_ID,
    BUILTIN_LOCAL_INVOCATION_ID, BUILTIN_WORKGROUP_ID, BinOp, CAP_GROUP_NON_UNIFORM,
    CAP_GROUP_NON_UNIFORM_BALLOT, CAP_INT64, CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES, CAP_SHADER,
    CmpOp, DEC_BINDING, DEC_BLOCK, DEC_BUILTIN, DEC_DESCRIPTOR_SET, DEC_OFFSET,
    EXEC_MODEL_GL_COMPUTE, GLSL_CEIL, GLSL_COS, GLSL_EXP2, GLSL_FLOOR, GLSL_FMA, GLSL_FMAX,
    GLSL_FMIN, GLSL_FRACT, GLSL_INVERSE_SQRT, GLSL_LOG2, GLSL_PACK_HALF2X16, GLSL_SIN, GLSL_SMAX,
    GLSL_SMIN, GLSL_SQRT, GLSL_TRUNC, GLSL_UMAX, GLSL_UMIN, GLSL_UNPACK_HALF2X16, Id, MEM_GLSL450,
    MEM_SEM_ACQUIRE_RELEASE, MEM_SEM_NONE, MEM_SEM_WORKGROUP_MEMORY, ModuleBuilder, SCOPE_DEVICE,
    SCOPE_SUBGROUP, SCOPE_WORKGROUP, STORAGE_FUNCTION, STORAGE_INPUT,
    STORAGE_PHYSICAL_STORAGE_BUFFER, STORAGE_PUSH_CONSTANT, STORAGE_UNIFORM, STORAGE_WORKGROUP,
    UnOp,
};

const LDS_WORDS: u32 = 16_384; // 64 KiB workgroup LDS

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

#[derive(Clone)]
struct LoopInfo {
    header_idx: usize,
    latch_idx: usize,
    merge_idx: usize,
    header_lbl: Id,
    body_lbl: Id,
    continue_lbl: Id,
    merge_lbl: Id,
}

/// ABI description for direct SPIR-V 1.6 compute modules compiled for `vkd3d-proton`'s
/// `VK_EXT_descriptor_heap` root-constant UBO (`DescriptorSet = 102, Binding = 0`).
#[derive(Debug, Clone)]
pub struct Vkd3dComputeAbi {
    pub workgroup_size: [u32; 3],
    /// Number of 64-bit raw VA root descriptors placed at offsets `0 .. 8 * raw_va_count`.
    pub raw_va_count: u32,
    /// Number of 32-bit `USER_DATA_SPACE` root constants at offsets `8 * raw_va_count ..`.
    pub user_data_dwords: u32,
    /// Pairs `(sgpr_idx, user_data_dword_idx)` loaded into initial SGPRs.
    pub sgpr_user_data: Vec<(u8, u32)>,
    /// System SGPR indices `([tgid_x, tgid_y, tgid_z], tg_size)` from `ComputeIo::system_sgprs()`.
    pub system_sgprs: ([Option<u8>; 3], Option<u8>),
    /// Number of initialized thread-ID VGPRs (`v0..thread_id_vgprs`) from `ComputeIo::thread_id_vgprs()`.
    pub thread_id_vgprs: u8,
}

/// ABI description for direct SPIR-V 1.6 compute modules compiled for `vkback`'s
/// 256-byte `PushConstant` block (`layout.rs`: `push_base` words, root VAs, then user data).
#[derive(Debug, Clone)]
pub struct VkbackComputeAbi {
    pub workgroup_size: [u32; 3],
    /// Word offset of this stage's push block (`shader::push_base_of`).
    pub push_base_dwords: u32,
    /// Number of 64-bit raw VA root descriptors placed at `push_base .. push_base + 2 * raw_va_count`.
    pub raw_va_count: u32,
    /// Number of 32-bit user-data dwords placed after the root descriptors.
    pub user_data_dwords: u32,
    /// Pairs `(sgpr_idx, user_data_dword_idx)` loaded into initial SGPRs.
    pub sgpr_user_data: Vec<(u8, u32)>,
    /// System SGPR indices `([tgid_x, tgid_y, tgid_z], tg_size)` from `ComputeIo::system_sgprs()`.
    pub system_sgprs: ([Option<u8>; 3], Option<u8>),
    /// Number of initialized thread-ID VGPRs (`v0..thread_id_vgprs`) from `ComputeIo::thread_id_vgprs()`.
    pub thread_id_vgprs: u8,
}

enum ComputeInputAbi<'a> {
    StandalonePushConstants,
    Vkd3dDescriptorHeap(&'a Vkd3dComputeAbi),
    VkbackPushConstants(&'a VkbackComputeAbi),
}

/// Decodes raw GFX10 machine words and emits a SPIR-V 1.6 compute shader for `victory-vk`.
pub fn emit_compute_from_words(
    gfx10_words: &[u32],
    workgroup_size: [u32; 3],
) -> Result<SpirvCompute, ShaderError> {
    emit_compute_inner(
        gfx10_words,
        workgroup_size,
        ComputeInputAbi::StandalonePushConstants,
    )
}

/// Decodes raw GFX10 machine words and emits a SPIR-V 1.6 compute shader matching
/// `vkd3d-proton`'s `DescriptorSet = 102, Binding = 0` root-constant UBO layout.
pub fn emit_vkd3d_compute_from_words(
    gfx10_words: &[u32],
    abi: &Vkd3dComputeAbi,
) -> Result<SpirvCompute, ShaderError> {
    emit_compute_inner(
        gfx10_words,
        abi.workgroup_size,
        ComputeInputAbi::Vkd3dDescriptorHeap(abi),
    )
}

/// Decodes raw GFX10 machine words and emits a SPIR-V 1.6 compute shader matching
/// `vkback`'s `PushConstant` layout (`push_base` + root VAs + user data dwords).
pub fn emit_vkback_compute_from_words(
    gfx10_words: &[u32],
    abi: &VkbackComputeAbi,
) -> Result<SpirvCompute, ShaderError> {
    emit_compute_inner(
        gfx10_words,
        abi.workgroup_size,
        ComputeInputAbi::VkbackPushConstants(abi),
    )
}

fn init_workgroup_inputs(
    b: &mut ModuleBuilder,
    ty_ptr_in_v3u32: Id,
    system_sgprs: ([Option<u8>; 3], Option<u8>),
) -> (Option<Id>, Option<Id>, Option<Id>) {
    let need_wg = system_sgprs.0.iter().any(|o| o.is_some());
    let wgid = need_wg.then(|| {
        let v = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
        b.decorate(v, DEC_BUILTIN, &[BUILTIN_WORKGROUP_ID]);
        v
    });
    let lid = {
        let v = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
        b.decorate(v, DEC_BUILTIN, &[BUILTIN_LOCAL_INVOCATION_ID]);
        Some(v)
    };
    (None, wgid, lid)
}

#[allow(clippy::too_many_arguments)]
fn init_compute_reg_vars(
    b: &mut ModuleBuilder,
    root_var: Option<Id>,
    ty_ptr_root_u32: Option<Id>,
    raw_va_count: u32,
    user_data_dwords: u32,
    sgpr_user_data: &[(u8, u32)],
    system_sgprs: ([Option<u8>; 3], Option<u8>),
    thread_id_vgprs: u8,
    var_wgid: Option<Id>,
    var_lid: Option<Id>,
    (ty_u32, ty_v3u32, ty_ptr_fn_u32, c_0_u32): (Id, Id, Id, Id),
    sgpr_vars: &mut HashMap<u8, Id>,
    vgpr_vars: &mut HashMap<u8, Id>,
) {
    if let (Some(root_var), Some(ty_ptr_root_u32)) = (root_var, ty_ptr_root_u32) {
        for &(sgpr, ud_idx) in sgpr_user_data {
            if ud_idx < user_data_dwords {
                let m_idx = b.const_u32(ty_u32, raw_va_count + ud_idx);
                let ptr = b.access_chain(ty_ptr_root_u32, root_var, &[m_idx]);
                let val = b.load(ty_u32, ptr);
                let svar = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
                b.store(svar, val);
                sgpr_vars.insert(sgpr, svar);
            }
        }
    }
    if let Some(wgid_var) = var_wgid {
        let wgid_vec = b.load(ty_v3u32, wgid_var);
        for (comp, maybe_s) in system_sgprs.0.iter().enumerate() {
            if let Some(s) = *maybe_s {
                let val = b.composite_extract(ty_u32, wgid_vec, comp as u32);
                let svar = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
                b.store(svar, val);
                sgpr_vars.insert(s, svar);
            }
        }
    }
    if let Some(lid_var) = var_lid {
        let lid_vec = b.load(ty_v3u32, lid_var);
        for comp in 0..thread_id_vgprs.clamp(1, 3) {
            let val = b.composite_extract(ty_u32, lid_vec, u32::from(comp));
            let vvar = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
            b.store(vvar, val);
            vgpr_vars.insert(comp, vvar);
        }
    }
}

fn emit_compute_inner(
    gfx10_words: &[u32],
    workgroup_size: [u32; 3],
    abi: ComputeInputAbi<'_>,
) -> Result<SpirvCompute, ShaderError> {
    let mut bytes = Vec::with_capacity(gfx10_words.len() * 4);
    for &w in gfx10_words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let insts = decode(&bytes)?;

    let mut uses_lds = false;
    let mut uses_subgroup = false;
    let mut uses_bvh = false;
    let mut offset_to_idx: HashMap<usize, usize> = HashMap::with_capacity(insts.len());
    for (idx, inst) in insts.iter().enumerate() {
        offset_to_idx.insert(inst.offset, idx);
        match inst.fields(false) {
            Fields::Ds { .. } => uses_lds = true,
            Fields::Image { .. } => {
                if matches!(
                    inst.name(),
                    Some("image_bvh_intersect_ray" | "image_bvh64_intersect_ray")
                ) {
                    uses_bvh = true;
                }
            }
            Fields::Valu(_) => {
                if inst.name() == Some("v_readfirstlane_b32") {
                    uses_subgroup = true;
                }
            }
            Fields::Sopp { .. } => {}
            _ => {}
        }
    }

    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    b.capability(CAP_INT64);
    b.capability(CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES);
    if uses_subgroup {
        b.capability(CAP_GROUP_NON_UNIFORM);
        b.capability(CAP_GROUP_NON_UNIFORM_BALLOT);
    }
    let glsl = b.ext_inst_import("GLSL.std.450");
    let radv_bvh64 = uses_bvh.then(|| b.ext_inst_import("RADV.bvh64"));
    b.memory_model(ADDR_PHYSICAL_STORAGE_BUFFER64, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_bool = b.type_bool();
    let ty_u32 = b.type_int(32, 0);
    let ty_i32 = b.type_int(32, 1);
    let ty_u64 = b.type_int(64, 0);
    let ty_f32 = b.type_float(32);
    let ty_v2u32 = b.type_vector(ty_u32, 2);
    let ty_v2f32 = b.type_vector(ty_f32, 2);
    let ty_v3u32 = b.type_vector(ty_u32, 3);
    let ty_v3f32 = b.type_vector(ty_f32, 3);
    let ty_v4u32 = b.type_vector(ty_u32, 4);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let ty_ptr_in_v3u32 = b.type_pointer(STORAGE_INPUT, ty_v3u32);
    let ty_ptr_fn_u32 = b.type_pointer(STORAGE_FUNCTION, ty_u32);
    let ty_ptr_fn_bool = b.type_pointer(STORAGE_FUNCTION, ty_bool);
    let ty_ptr_psb_u32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u32);
    let ty_ptr_psb_u64 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u64);

    let (
        var_pc,
        var_ubo,
        ty_ptr_pc_u64,
        ty_ptr_pc_u32,
        ty_ptr_ubo_u32,
        push_constant_size,
    ) = match abi {
        ComputeInputAbi::StandalonePushConstants => {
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
            let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);
            (
                Some(var_pc),
                None,
                Some(ty_ptr_pc_u64),
                Some(ty_ptr_pc_u32),
                None,
                40u32,
            )
        }
        ComputeInputAbi::Vkd3dDescriptorHeap(vkd3d) => {
            let total = vkd3d.raw_va_count + vkd3d.user_data_dwords;
            let (ty_ptr_ubo_u32, var_ubo, push_sz) = if total > 0 {
                let mut members = Vec::with_capacity(total as usize);
                members.resize(vkd3d.raw_va_count as usize, ty_v2u32);
                members.resize(total as usize, ty_u32);
                let ty_ubo_struct = b.type_struct(&members);
                b.decorate(ty_ubo_struct, DEC_BLOCK, &[]);
                for idx in 0..vkd3d.raw_va_count {
                    b.member_decorate(ty_ubo_struct, idx, DEC_OFFSET, &[idx * 8]);
                }
                let base_off = vkd3d.raw_va_count * 8;
                for j in 0..vkd3d.user_data_dwords {
                    b.member_decorate(
                        ty_ubo_struct,
                        vkd3d.raw_va_count + j,
                        DEC_OFFSET,
                        &[base_off + j * 4],
                    );
                }
                let ty_ptr_ubo_struct = b.type_pointer(STORAGE_UNIFORM, ty_ubo_struct);
                let ty_ptr_ubo_u32 = b.type_pointer(STORAGE_UNIFORM, ty_u32);
                let var_ubo = b.global_variable(ty_ptr_ubo_struct, STORAGE_UNIFORM);
                b.decorate(var_ubo, DEC_DESCRIPTOR_SET, &[102]);
                b.decorate(var_ubo, DEC_BINDING, &[0]);
                (Some(ty_ptr_ubo_u32), Some(var_ubo), base_off + vkd3d.user_data_dwords * 4)
            } else {
                (None, None, 0u32)
            };
            (None, var_ubo, None, None, ty_ptr_ubo_u32, push_sz)
        }
        ComputeInputAbi::VkbackPushConstants(vkback) => {
            let total = vkback.raw_va_count + vkback.user_data_dwords;
            let base_bytes = vkback.push_base_dwords * 4;
            if total > 0 {
                let mut members = Vec::with_capacity(total as usize);
                members.resize(vkback.raw_va_count as usize, ty_v2u32);
                members.resize(total as usize, ty_u32);
                let ty_pc_struct = b.type_struct(&members);
                b.decorate(ty_pc_struct, DEC_BLOCK, &[]);
                for idx in 0..vkback.raw_va_count {
                    b.member_decorate(ty_pc_struct, idx, DEC_OFFSET, &[base_bytes + idx * 8]);
                }
                let ud_base = base_bytes + vkback.raw_va_count * 8;
                for j in 0..vkback.user_data_dwords {
                    b.member_decorate(
                        ty_pc_struct,
                        vkback.raw_va_count + j,
                        DEC_OFFSET,
                        &[ud_base + j * 4],
                    );
                }
                let ty_ptr_pc_struct = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_pc_struct);
                let ty_ptr_pc_u32 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u32);
                let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);
                (
                    Some(var_pc),
                    None,
                    None,
                    Some(ty_ptr_pc_u32),
                    None,
                    ud_base + vkback.user_data_dwords * 4,
                )
            } else {
                (None, None, None, None, None, 0u32)
            }
        }
    };

    let c_0_u32 = b.const_u32(ty_u32, 0);
    let c_1_u32 = b.const_u32(ty_u32, 1);
    let c_2_u32 = b.const_u32(ty_u32, 2);
    let c_3_u32 = b.const_u32(ty_u32, 3);
    let c_4_u32 = b.const_u32(ty_u32, 4);
    let c_1_0_f32 = b.const_f32(ty_f32, 1.0);
    let c_32_u64 = b.const_u64(ty_u64, 32);
    let c_false = b.const_bool(ty_bool, false);

    let (var_lds, ty_ptr_wg_u32) = if uses_lds {
        let c_lds_len = b.const_u32(ty_u32, LDS_WORDS);
        let ty_lds_arr = b.type_array(ty_u32, c_lds_len);
        let ty_ptr_wg_arr = b.type_pointer(STORAGE_WORKGROUP, ty_lds_arr);
        let ty_ptr_wg_u32 = b.type_pointer(STORAGE_WORKGROUP, ty_u32);
        let var_lds = b.global_variable(ty_ptr_wg_arr, STORAGE_WORKGROUP);
        (Some(var_lds), Some(ty_ptr_wg_u32))
    } else {
        (None, None)
    };

    let (var_gid, var_wgid, var_lid) = match abi {
        ComputeInputAbi::StandalonePushConstants => {
            let gid = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
            b.decorate(gid, DEC_BUILTIN, &[BUILTIN_GLOBAL_INVOCATION_ID]);
            let lid = if uses_lds {
                let v = b.global_variable(ty_ptr_in_v3u32, STORAGE_INPUT);
                b.decorate(v, DEC_BUILTIN, &[BUILTIN_LOCAL_INVOCATION_ID]);
                Some(v)
            } else {
                None
            };
            (Some(gid), None, lid)
        }
        ComputeInputAbi::Vkd3dDescriptorHeap(vkd3d) => init_workgroup_inputs(&mut b, ty_ptr_in_v3u32, vkd3d.system_sgprs),
        ComputeInputAbi::VkbackPushConstants(vkback) => init_workgroup_inputs(&mut b, ty_ptr_in_v3u32, vkback.system_sgprs),
    };

    // Pre-scan structured loops (`target_idx <= i`).
    let mut loops: Vec<LoopInfo> = Vec::new();
    for (idx, inst) in insts.iter().enumerate() {
        let name = inst.name().unwrap_or("");
        if let Fields::Sopp { imm } = inst.fields(false)
            && matches!(
                name,
                "s_branch" | "s_cbranch_scc0" | "s_cbranch_scc1" | "s_cbranch_vccz" | "s_cbranch_vccnz"
            )
        {
            let target_byte = (inst.offset as isize + 4 + isize::from(imm as i16) * 4) as usize;
            let Some(&target_idx) = offset_to_idx.get(&target_byte) else {
                return Err(ShaderError::Unsupported {
                    offset: inst.offset,
                    what: "branch outside kernel",
                });
            };
            if target_idx <= idx {
                loops.push(LoopInfo {
                    header_idx: target_idx,
                    latch_idx: idx,
                    merge_idx: idx + 1,
                    header_lbl: b.alloc_id(),
                    body_lbl: b.alloc_id(),
                    continue_lbl: b.alloc_id(),
                    merge_lbl: b.alloc_id(),
                });
            }
        }
    }

    let mut interfaces = Vec::new();
    for v in [var_gid, var_wgid, var_lid, var_pc, var_ubo, var_lds].into_iter().flatten() {
        interfaces.push(v);
    }

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(EXEC_MODEL_GL_COMPUTE, main_id, "main", &interfaces);
    b.execution_mode_local_size(
        main_id,
        workgroup_size[0],
        workgroup_size[1],
        workgroup_size[2],
    );

    let vcc_var = b.function_variable_init(ty_ptr_fn_bool, c_false);
    let scc_var = b.function_variable_init(ty_ptr_fn_bool, c_false);

    let mut sgpr_vars: HashMap<u8, Id> = HashMap::new();
    let mut vgpr_vars: HashMap<u8, Id> = HashMap::new();

    match abi {
        ComputeInputAbi::StandalonePushConstants => {
            let var_pc = var_pc.unwrap();
            let ty_ptr_pc_u64 = ty_ptr_pc_u64.unwrap();
            let ty_ptr_pc_u32 = ty_ptr_pc_u32.unwrap();
            let gid_vec = b.load(ty_v3u32, var_gid.unwrap());
            let gid_x = b.composite_extract(ty_u32, gid_vec, 0);

            let member_consts = [c_0_u32, c_1_u32, c_2_u32, c_3_u32];
            for (idx, &mc) in member_consts.iter().enumerate() {
                let base_s = (idx as u8) * 2;
                let ptr = b.access_chain(ty_ptr_pc_u64, var_pc, &[mc]);
                let val64 = b.load(ty_u64, ptr);
                let lo = b.uconvert(ty_u32, val64);
                let hi64 = b.binop(BinOp::LShr, ty_u64, val64, c_32_u64);
                let hi = b.uconvert(ty_u32, hi64);
                let lo_var = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
                let hi_var = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
                b.store(lo_var, lo);
                b.store(hi_var, hi);
                sgpr_vars.insert(base_s, lo_var);
                sgpr_vars.insert(base_s + 1, hi_var);
            }
            let ptr_count = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_4_u32]);
            let count_val = b.load(ty_u32, ptr_count);
            let s8_var = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
            b.store(s8_var, count_val);
            sgpr_vars.insert(8, s8_var);

            let v0_var = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
            b.store(v0_var, gid_x);
            vgpr_vars.insert(0, v0_var);
        }
        ComputeInputAbi::Vkd3dDescriptorHeap(vkd3d) => init_compute_reg_vars(
            &mut b,
            var_ubo,
            ty_ptr_ubo_u32,
            vkd3d.raw_va_count,
            vkd3d.user_data_dwords,
            &vkd3d.sgpr_user_data,
            vkd3d.system_sgprs,
            vkd3d.thread_id_vgprs,
            var_wgid,
            var_lid,
            (ty_u32, ty_v3u32, ty_ptr_fn_u32, c_0_u32),
            &mut sgpr_vars,
            &mut vgpr_vars,
        ),
        ComputeInputAbi::VkbackPushConstants(vkback) => init_compute_reg_vars(
            &mut b,
            var_pc,
            ty_ptr_pc_u32,
            vkback.raw_va_count,
            vkback.user_data_dwords,
            &vkback.sgpr_user_data,
            vkback.system_sgprs,
            vkback.thread_id_vgprs,
            var_wgid,
            var_lid,
            (ty_u32, ty_v3u32, ty_ptr_fn_u32, c_0_u32),
            &mut sgpr_vars,
            &mut vgpr_vars,
        ),
    }

    let mut emitter = Emitter {
        b: &mut b,
        glsl,
        radv_bvh64,
        ty_bool,
        ty_u32,
        ty_i32,
        ty_u64,
        ty_f32,
        ty_v2u32,
        ty_v2f32,
        ty_v3f32,
        ty_v4u32,
        ty_ptr_fn_u32,
        ty_ptr_psb_u32,
        ty_ptr_psb_u64,
        ty_ptr_wg_u32,
        var_lds,
        c_0_u32,
        c_1_0_f32,
        c_32_u64,
        vcc_var,
        scc_var,
        sgpr_vars,
        vgpr_vars,
    };

    let mut pending_merges: HashMap<usize, Vec<Id>> = HashMap::new();
    let exit_lbl = emitter.b.alloc_id();
    let mut in_block = true;

    for idx in 0..insts.len() {
        // Close / open loops ending or starting at `idx`.
        for lp in loops.iter().filter(|l| l.merge_idx == idx) {
            if in_block {
                emitter.b.branch(lp.merge_lbl);
            }
            emitter.b.block(lp.merge_lbl);
            in_block = true;
        }
        if let Some(merges) = pending_merges.remove(&idx) {
            for lbl in merges {
                if in_block {
                    emitter.b.branch(lbl);
                }
                emitter.b.block(lbl);
                in_block = true;
            }
        }
        // Sort headers outer-to-inner (largest merge_idx first).
        let mut starting: Vec<&LoopInfo> = loops.iter().filter(|l| l.header_idx == idx).collect();
        starting.sort_by(|a, b| b.merge_idx.cmp(&a.merge_idx));
        for lp in starting {
            if in_block {
                emitter.b.branch(lp.header_lbl);
            }
            emitter.b.block(lp.header_lbl);
            emitter.b.loop_merge(lp.merge_lbl, lp.continue_lbl, 0);
            emitter.b.branch(lp.body_lbl);
            emitter.b.block(lp.body_lbl);
            in_block = true;
        }

        if !in_block {
            continue;
        }

        let inst = &insts[idx];
        let name = inst.name().unwrap_or("");
        let fields = inst.fields(false);
        match fields {
            Fields::Sopp { imm } => match name {
                "s_endpgm" | "s_endpgm_saved" | "s_endpgm_ordered_ps_done" => {
                    emitter.b.branch(exit_lbl);
                    in_block = false;
                    if pending_merges.is_empty() && loops.iter().all(|l| l.merge_idx <= idx) {
                        break;
                    }
                }
                "s_nop" | "s_waitcnt" | "s_waitcnt_vscnt" | "s_waitcnt_vmcnt" | "s_clause"
                | "s_setprio" | "s_sendmsg" => {}
                "s_barrier" => {
                    let scope = emitter.b.const_u32(emitter.ty_u32, SCOPE_WORKGROUP);
                    let sem = emitter.b.const_u32(
                        emitter.ty_u32,
                        MEM_SEM_ACQUIRE_RELEASE | MEM_SEM_WORKGROUP_MEMORY,
                    );
                    emitter.b.control_barrier(scope, scope, sem);
                }
                "s_branch" | "s_cbranch_scc0" | "s_cbranch_scc1" | "s_cbranch_vccz"
                | "s_cbranch_vccnz" => {
                    let target_byte =
                        (inst.offset as isize + 4 + isize::from(imm as i16) * 4) as usize;
                    let target_idx = offset_to_idx[&target_byte];
                    let cond = match name {
                        "s_cbranch_scc1" => Some(emitter.read_scc()),
                        "s_cbranch_scc0" => {
                            let s = emitter.read_scc();
                            Some(emitter.b.logical_not(emitter.ty_bool, s))
                        }
                        "s_cbranch_vccnz" => Some(emitter.read_vcc()),
                        "s_cbranch_vccz" => {
                            let v = emitter.read_vcc();
                            Some(emitter.b.logical_not(emitter.ty_bool, v))
                        }
                        _ => None,
                    };
                    if let Some(lp) = loops.iter().find(|l| l.latch_idx == idx) {
                        if let Some(c) = cond {
                            emitter.b.branch_conditional(c, lp.continue_lbl, lp.merge_lbl);
                        } else {
                            emitter.b.branch(lp.continue_lbl);
                        }
                        emitter.b.block(lp.continue_lbl);
                        emitter.b.branch(lp.header_lbl);
                        in_block = false;
                    } else if target_idx > idx {
                        if let Some(c) = cond {
                            let merge_lbl = emitter.b.alloc_id();
                            let fall_lbl = emitter.b.alloc_id();
                            emitter.b.selection_merge(merge_lbl, 0);
                            emitter.b.branch_conditional(c, merge_lbl, fall_lbl);
                            emitter.b.block(fall_lbl);
                            pending_merges.entry(target_idx).or_default().push(merge_lbl);
                        } else {
                            let jump_lbl = emitter.b.alloc_id();
                            emitter.b.branch(jump_lbl);
                            pending_merges.entry(target_idx).or_default().push(jump_lbl);
                            in_block = false;
                        }
                    } else {
                        return Err(ShaderError::Unsupported {
                            offset: inst.offset,
                            what: "unstructured backward branch",
                        });
                    }
                }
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
            Fields::Ds {
                dst,
                addr,
                data,
                offset0,
                offset1,
                gds,
            } => {
                if gds {
                    return Err(ShaderError::Unsupported {
                        offset: inst.offset,
                        what: "gds",
                    });
                }
                emitter.emit_ds(inst.offset, name, dst, addr, &data, offset0, offset1)?;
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
            Fields::Image {
                data,
                addr,
                rsrc,
                a16,
                d16,
                tfe,
                lwe,
                ..
            } => {
                emitter.emit_image(inst.offset, name, data, &addr, rsrc, a16, d16, tfe, lwe)?;
            }
            _ => {
                return Err(ShaderError::Unsupported {
                    offset: inst.offset,
                    what: name_static(name),
                });
            }
        }
    }

    let end_idx = insts.len();
    for lp in loops.iter().filter(|l| l.merge_idx >= end_idx) {
        if in_block {
            emitter.b.branch(lp.merge_lbl);
        }
        emitter.b.block(lp.merge_lbl);
        in_block = true;
    }
    let mut tail_keys: Vec<usize> = pending_merges.keys().copied().collect();
    tail_keys.sort_unstable();
    for k in tail_keys {
        if let Some(merges) = pending_merges.remove(&k) {
            for lbl in merges {
                if in_block {
                    emitter.b.branch(lbl);
                }
                emitter.b.block(lbl);
                in_block = true;
            }
        }
    }
    if in_block {
        emitter.b.branch(exit_lbl);
    }
    emitter.b.block(exit_lbl);
    emitter.b.end_function();

    Ok(SpirvCompute {
        words: b.finish(),
        workgroup_size,
        push_constant_size,
    })
}

pub(super) struct Emitter<'a> {
    pub(super) b: &'a mut ModuleBuilder,
    pub(super) glsl: Id,
    pub(super) radv_bvh64: Option<Id>,
    pub(super) ty_bool: Id,
    pub(super) ty_u32: Id,
    pub(super) ty_i32: Id,
    pub(super) ty_u64: Id,
    pub(super) ty_f32: Id,
    pub(super) ty_v2u32: Id,
    pub(super) ty_v2f32: Id,
    pub(super) ty_v3f32: Id,
    pub(super) ty_v4u32: Id,
    pub(super) ty_ptr_fn_u32: Id,
    pub(super) ty_ptr_psb_u32: Id,
    pub(super) ty_ptr_psb_u64: Id,
    pub(super) ty_ptr_wg_u32: Option<Id>,
    pub(super) var_lds: Option<Id>,
    pub(super) c_0_u32: Id,
    pub(super) c_1_0_f32: Id,
    pub(super) c_32_u64: Id,
    pub(super) vcc_var: Id,
    pub(super) scc_var: Id,
    pub(super) sgpr_vars: HashMap<u8, Id>,
    pub(super) vgpr_vars: HashMap<u8, Id>,
}

impl<'a> Emitter<'a> {
    pub(super) fn sgpr_var(&mut self, code: u8) -> Id {
        if let Some(&v) = self.sgpr_vars.get(&code) {
            return v;
        }
        let v = self.b.function_variable_init(self.ty_ptr_fn_u32, self.c_0_u32);
        self.sgpr_vars.insert(code, v);
        v
    }

    pub(super) fn vgpr_var(&mut self, reg: u8) -> Id {
        if let Some(&v) = self.vgpr_vars.get(&reg) {
            return v;
        }
        let v = self.b.function_variable_init(self.ty_ptr_fn_u32, self.c_0_u32);
        self.vgpr_vars.insert(reg, v);
        v
    }

    pub(super) fn read_scc(&mut self) -> Id {
        self.b.load(self.ty_bool, self.scc_var)
    }

    pub(super) fn write_scc(&mut self, val: Id) {
        self.b.store(self.scc_var, val);
    }

    pub(super) fn read_vcc(&mut self) -> Id {
        self.b.load(self.ty_bool, self.vcc_var)
    }

    pub(super) fn write_vcc(&mut self, val: Id) {
        self.b.store(self.vcc_var, val);
    }

    pub(super) fn read_u32(&mut self, offset: usize, op: Operand) -> Result<Id, ShaderError> {
        match op {
            Operand::Const(code) => {
                if code == 251 {
                    let c_neg1 = self.b.const_u32(self.ty_u32, u32::MAX);
                    let cond = self.read_vcc();
                    return Ok(self.b.select(self.ty_u32, cond, c_neg1, self.c_0_u32));
                }
                if code == 253 {
                    let c_1 = self.b.const_u32(self.ty_u32, 1);
                    let cond = self.read_scc();
                    return Ok(self.b.select(self.ty_u32, cond, c_1, self.c_0_u32));
                }
                let bits = decode_inline_const(offset, code)?;
                Ok(self.b.const_u32(self.ty_u32, bits))
            }
            Operand::Literal(lit) => Ok(self.b.const_u32(self.ty_u32, lit)),
            Operand::Scalar { code, .. } => {
                if code == NULL {
                    return Ok(self.c_0_u32);
                }
                let var = self.sgpr_var(code);
                Ok(self.b.load(self.ty_u32, var))
            }
            Operand::Vector { reg, .. } => {
                let var = self.vgpr_var(reg);
                Ok(self.b.load(self.ty_u32, var))
            }
            Operand::Attr { .. } => Err(ShaderError::Unsupported {
                offset,
                what: "attribute operand in compute",
            }),
        }
    }

    pub(super) fn read_f32(&mut self, offset: usize, op: Operand, abs: bool, neg: bool) -> Result<Id, ShaderError> {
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

    pub(super) fn read_u64(&mut self, offset: usize, op: Operand) -> Result<Id, ShaderError> {
        match op {
            Operand::Scalar { code, .. } => {
                if code == NULL {
                    return Ok(self.b.const_u64(self.ty_u64, 0));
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

    pub(super) fn write_u32(&mut self, offset: usize, dst: Operand, val: Id) -> Result<(), ShaderError> {
        match dst {
            Operand::Scalar { code, .. } => {
                if code != NULL {
                    let var = self.sgpr_var(code);
                    self.b.store(var, val);
                }
                Ok(())
            }
            Operand::Vector { reg, .. } => {
                let var = self.vgpr_var(reg);
                self.b.store(var, val);
                Ok(())
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: "non-register destination",
            }),
        }
    }

    fn write_u64(&mut self, offset: usize, dst: Operand, val64: Id) -> Result<(), ShaderError> {
        let lo = self.b.uconvert(self.ty_u32, val64);
        let hi64 = self.b.binop(BinOp::LShr, self.ty_u64, val64, self.c_32_u64);
        let hi = self.b.uconvert(self.ty_u32, hi64);
        match dst {
            Operand::Scalar { code, .. } => {
                if code != NULL {
                    let v_lo = self.sgpr_var(code);
                    let v_hi = self.sgpr_var(code.saturating_add(1));
                    self.b.store(v_lo, lo);
                    self.b.store(v_hi, hi);
                }
                Ok(())
            }
            Operand::Vector { reg, .. } => {
                let v_lo = self.vgpr_var(reg);
                let v_hi = self.vgpr_var(reg.saturating_add(1));
                self.b.store(v_lo, lo);
                self.b.store(v_hi, hi);
                Ok(())
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: "non-register 64-bit destination",
            }),
        }
    }

    pub(super) fn write_f32(&mut self, offset: usize, dst: Operand, val: Id) -> Result<(), ShaderError> {
        let bits = self.b.bitcast(self.ty_u32, val);
        self.write_u32(offset, dst, bits)
    }

    fn set_scc_nz(&mut self, val: Id) {
        let nz = self.b.cmp(CmpOp::INe, self.ty_bool, val, self.c_0_u32);
        self.write_scc(nz);
    }

    pub(super) fn emit_sop(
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
        if let Some(cmp) = match name {
            "s_cmp_eq_u32" | "s_cmp_eq_i32" => Some(CmpOp::IEq),
            "s_cmp_lg_u32" | "s_cmp_lg_i32" => Some(CmpOp::INe),
            "s_cmp_lt_u32" => Some(CmpOp::ULt),
            "s_cmp_le_u32" => Some(CmpOp::ULe),
            "s_cmp_gt_u32" => Some(CmpOp::UGt),
            "s_cmp_ge_u32" => Some(CmpOp::UGe),
            "s_cmp_lt_i32" => Some(CmpOp::SLt),
            "s_cmp_le_i32" => Some(CmpOp::SLe),
            "s_cmp_gt_i32" => Some(CmpOp::SGt),
            "s_cmp_ge_i32" => Some(CmpOp::SGe),
            _ => None,
        } {
            let a = self.read_u32(offset, src[0])?;
            let b = self.read_u32(offset, src[1])?;
            let res = self.b.cmp(cmp, self.ty_bool, a, b);
            self.write_scc(res);
            return Ok(());
        }
        if let Some(cmp) = match name {
            "s_cmp_eq_u64" => Some(CmpOp::IEq),
            "s_cmp_lg_u64" => Some(CmpOp::INe),
            _ => None,
        } {
            let a = self.read_u64(offset, src[0])?;
            let b = self.read_u64(offset, src[1])?;
            let res = self.b.cmp(cmp, self.ty_bool, a, b);
            self.write_scc(res);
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
            "s_mov_b64" => {
                let v = self.read_u64(offset, src[0])?;
                self.write_u64(offset, dst, v)
            }
            "s_movk_i32" => {
                let s = i32::from(imm.unwrap_or(0) as i16) as u32;
                let v = self.b.const_u32(self.ty_u32, s);
                self.write_u32(offset, dst, v)
            }
            "s_cselect_b32" => {
                let t = self.read_u32(offset, src[0])?;
                let f = self.read_u32(offset, src[1])?;
                let cond = self.read_scc();
                let r = self.b.select(self.ty_u32, cond, t, f);
                self.write_u32(offset, dst, r)
            }
            "s_not_b32" => {
                let a = self.read_u32(offset, src[0])?;
                let r = self.b.unop(UnOp::BitNot, self.ty_u32, a);
                self.set_scc_nz(r);
                self.write_u32(offset, dst, r)
            }
            "s_add_u32" | "s_add_i32" | "s_sub_u32" | "s_sub_i32" | "s_mul_i32"
            | "s_lshl_b32" | "s_lshr_b32" | "s_ashr_i32" | "s_and_b32" | "s_or_b32"
            | "s_xor_b32" => {
                let op = match name {
                    "s_add_u32" | "s_add_i32" => BinOp::IAdd,
                    "s_sub_u32" | "s_sub_i32" => BinOp::ISub,
                    "s_mul_i32" => BinOp::IMul,
                    "s_lshl_b32" => BinOp::Shl,
                    "s_lshr_b32" => BinOp::LShr,
                    "s_ashr_i32" => BinOp::AShr,
                    "s_and_b32" => BinOp::And,
                    "s_or_b32" => BinOp::Or,
                    _ => BinOp::Xor,
                };
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.binop(op, self.ty_u32, a, b);
                if matches!(op, BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Shl | BinOp::LShr | BinOp::AShr) {
                    self.set_scc_nz(r);
                } else if matches!(name, "s_add_u32" | "s_add_i32") {
                    let ovf = self.b.cmp(CmpOp::ULt, self.ty_bool, r, a);
                    self.write_scc(ovf);
                }
                self.write_u32(offset, dst, r)
            }
            "s_addc_u32" => {
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let c_in = self.read_scc();
                let c1 = self.b.const_u32(self.ty_u32, 1);
                let carry = self.b.select(self.ty_u32, c_in, c1, self.c_0_u32);
                let sum0 = self.b.binop(BinOp::IAdd, self.ty_u32, a, b);
                let r = self.b.binop(BinOp::IAdd, self.ty_u32, sum0, carry);
                self.write_u32(offset, dst, r)
            }
            "s_min_u32" | "s_max_u32" | "s_min_i32" | "s_max_i32" => {
                let inst_id = match name {
                    "s_min_u32" => GLSL_UMIN,
                    "s_max_u32" => GLSL_UMAX,
                    "s_min_i32" => GLSL_SMIN,
                    _ => GLSL_SMAX,
                };
                let a = self.read_u32(offset, src[0])?;
                let b = self.read_u32(offset, src[1])?;
                let r = self.b.ext_inst(self.ty_u32, self.glsl, inst_id, &[a, b]);
                self.write_u32(offset, dst, r)
            }
            "s_and_b64" | "s_or_b64" | "s_xor_b64" => {
                let op = match name {
                    "s_and_b64" => BinOp::And,
                    "s_or_b64" => BinOp::Or,
                    _ => BinOp::Xor,
                };
                let a = self.read_u64(offset, src[0])?;
                let b = self.read_u64(offset, src[1])?;
                let r = self.b.binop(op, self.ty_u64, a, b);
                let c0 = self.b.const_u64(self.ty_u64, 0);
                let nz = self.b.cmp(CmpOp::INe, self.ty_bool, r, c0);
                self.write_scc(nz);
                self.write_u64(offset, dst, r)
            }
            "s_bfe_u32" | "s_bfe_i32" => {
                let base = self.read_u32(offset, src[0])?;
                let pack = self.read_u32(offset, src[1])?;
                let c_1f = self.b.const_u32(self.ty_u32, 0x1F);
                let c_16 = self.b.const_u32(self.ty_u32, 16);
                let c_7f = self.b.const_u32(self.ty_u32, 0x7F);
                let bit_off = self.b.binop(BinOp::And, self.ty_u32, pack, c_1f);
                let shr16 = self.b.binop(BinOp::LShr, self.ty_u32, pack, c_16);
                let bit_cnt = self.b.binop(BinOp::And, self.ty_u32, shr16, c_7f);
                let r = if name == "s_bfe_u32" {
                    self.b.bitfield_u_extract(self.ty_u32, base, bit_off, bit_cnt)
                } else {
                    let s = self.b.bitcast(self.ty_i32, base);
                    let e = self.b.bitfield_s_extract(self.ty_i32, s, bit_off, bit_cnt);
                    self.b.bitcast(self.ty_u32, e)
                };
                self.set_scc_nz(r);
                self.write_u32(offset, dst, r)
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }

    pub(super) fn emit_smem(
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
        let count: u8 = match name {
            "s_load_dword" => 1,
            "s_load_dwordx2" => 2,
            "s_load_dwordx4" => 4,
            "s_load_dwordx8" => 8,
            "s_load_dwordx16" => 16,
            _ => {
                return Err(ShaderError::Unsupported {
                    offset,
                    what: name_static(name),
                });
            }
        };
        if count == 2 {
            let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u64, addr);
            let val = self.b.load_aligned(self.ty_u64, ptr, 8);
            return self.write_u64(offset, dst, val);
        }
        let Operand::Scalar { code, .. } = dst else {
            return Err(ShaderError::Unsupported {
                offset,
                what: "non-sgpr smem load dst",
            });
        };
        for i in 0..count {
            let off = self.b.const_u64(self.ty_u64, u64::from(i) * 4);
            let lane_addr = self.b.binop(BinOp::IAdd, self.ty_u64, addr, off);
            let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, lane_addr);
            let val = self.b.load_aligned(self.ty_u32, ptr, 4);
            self.write_u32(
                offset,
                Operand::Scalar {
                    code: code.saturating_add(i),
                    dwords: 1,
                },
                val,
            )?;
        }
        Ok(())
    }

    pub(super) fn emit_valu(&mut self, offset: usize, name: &str, v: &Valu) -> Result<(), ShaderError> {
        if matches!(name, "v_nop" | "v_pipeflush" | "v_clrexcp") {
            return Ok(());
        }
        if let Some(cmp) = match name {
            "v_cmp_eq_u32" => Some(CmpOp::IEq),
            "v_cmp_ne_u32" | "v_cmp_lg_u32" => Some(CmpOp::INe),
            "v_cmp_lt_u32" => Some(CmpOp::ULt),
            "v_cmp_le_u32" => Some(CmpOp::ULe),
            "v_cmp_gt_u32" => Some(CmpOp::UGt),
            "v_cmp_ge_u32" => Some(CmpOp::UGe),
            "v_cmp_eq_i32" => Some(CmpOp::IEq),
            "v_cmp_ne_i32" | "v_cmp_lg_i32" => Some(CmpOp::INe),
            "v_cmp_lt_i32" => Some(CmpOp::SLt),
            "v_cmp_le_i32" => Some(CmpOp::SLe),
            "v_cmp_gt_i32" => Some(CmpOp::SGt),
            "v_cmp_ge_i32" => Some(CmpOp::SGe),
            _ => None,
        } {
            let a = self.read_u32(offset, v.src[0])?;
            let b = self.read_u32(offset, v.src[1])?;
            let res = self.b.cmp(cmp, self.ty_bool, a, b);
            self.write_vcc(res);
            return Ok(());
        }
        let abs = |i: usize| (v.abs >> i) & 1 != 0;
        let neg = |i: usize| (v.neg >> i) & 1 != 0;
        if let Some(cmp) = match name {
            "v_cmp_eq_f32" => Some(CmpOp::FEq),
            "v_cmp_lg_f32" | "v_cmp_neq_f32" => Some(CmpOp::FNe),
            "v_cmp_lt_f32" => Some(CmpOp::FLt),
            "v_cmp_le_f32" => Some(CmpOp::FLe),
            "v_cmp_gt_f32" => Some(CmpOp::FGt),
            "v_cmp_ge_f32" => Some(CmpOp::FGe),
            _ => None,
        } {
            let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
            let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
            let res = self.b.cmp(cmp, self.ty_bool, a, b);
            self.write_vcc(res);
            return Ok(());
        }

        let Some(dst) = v.dst else {
            return Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            });
        };
        match name {
            "v_cndmask_b32" => {
                let f_val = self.read_u32(offset, v.src[0])?;
                let t_val = self.read_u32(offset, v.src[1])?;
                let cond = self.read_vcc();
                let r = self.b.select(self.ty_u32, cond, t_val, f_val);
                self.write_u32(offset, dst, r)
            }
            "v_mov_b32" => {
                let val = self.read_u32(offset, v.src[0])?;
                self.write_u32(offset, dst, val)
            }
            "v_readfirstlane_b32" => {
                let val = self.read_u32(offset, v.src[0])?;
                let sub = self.b.const_u32(self.ty_u32, SCOPE_SUBGROUP);
                let r = self.b.group_broadcast_first(self.ty_u32, sub, val);
                self.write_u32(offset, dst, r)
            }
            "v_lshlrev_b32" | "v_lshrrev_b32" | "v_ashrrev_i32" => {
                let op = match name {
                    "v_lshlrev_b32" => BinOp::Shl,
                    "v_lshrrev_b32" => BinOp::LShr,
                    _ => BinOp::AShr,
                };
                let sh = self.read_u32(offset, v.src[0])?;
                let x = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(op, self.ty_u32, x, sh);
                self.write_u32(offset, dst, r)
            }
            "v_add_nc_u32" | "v_add_u32" | "v_add_co_u32" | "v_sub_nc_u32" | "v_sub_u32"
            | "v_sub_co_u32" | "v_mul_lo_u32" | "v_mul_i32_i24" | "v_mul_u32_u24" | "v_and_b32"
            | "v_or_b32" | "v_xor_b32" => {
                let op = match name {
                    "v_add_nc_u32" | "v_add_u32" | "v_add_co_u32" => BinOp::IAdd,
                    "v_sub_nc_u32" | "v_sub_u32" | "v_sub_co_u32" => BinOp::ISub,
                    "v_mul_lo_u32" | "v_mul_i32_i24" | "v_mul_u32_u24" => BinOp::IMul,
                    "v_and_b32" => BinOp::And,
                    "v_or_b32" => BinOp::Or,
                    _ => BinOp::Xor,
                };
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(op, self.ty_u32, a, b);
                self.write_u32(offset, dst, r)
            }
            "v_subrev_nc_u32" | "v_subrev_u32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.binop(BinOp::ISub, self.ty_u32, b, a);
                self.write_u32(offset, dst, r)
            }
            "v_add3_u32" | "v_or3_b32" => {
                let op = if name == "v_add3_u32" { BinOp::IAdd } else { BinOp::Or };
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let c = self.read_u32(offset, v.src[2])?;
                let ab = self.b.binop(op, self.ty_u32, a, b);
                let r = self.b.binop(op, self.ty_u32, ab, c);
                self.write_u32(offset, dst, r)
            }
            "v_lshl_add_u32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let s = self.read_u32(offset, v.src[1])?;
                let c = self.read_u32(offset, v.src[2])?;
                let sh = self.b.binop(BinOp::Shl, self.ty_u32, a, s);
                let r = self.b.binop(BinOp::IAdd, self.ty_u32, sh, c);
                self.write_u32(offset, dst, r)
            }
            "v_and_or_b32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let c = self.read_u32(offset, v.src[2])?;
                let anded = self.b.binop(BinOp::And, self.ty_u32, a, b);
                let r = self.b.binop(BinOp::Or, self.ty_u32, anded, c);
                self.write_u32(offset, dst, r)
            }
            "v_mad_u32_u24" | "v_mad_i32_i24" => {
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let c = self.read_u32(offset, v.src[2])?;
                let mul = self.b.binop(BinOp::IMul, self.ty_u32, a, b);
                let r = self.b.binop(BinOp::IAdd, self.ty_u32, mul, c);
                self.write_u32(offset, dst, r)
            }
            "v_bfe_u32" | "v_bfe_i32" => {
                let base = self.read_u32(offset, v.src[0])?;
                let bit_off = self.read_u32(offset, v.src[1])?;
                let bit_cnt = self.read_u32(offset, v.src[2])?;
                let c_1f = self.b.const_u32(self.ty_u32, 0x1F);
                let off_m = self.b.binop(BinOp::And, self.ty_u32, bit_off, c_1f);
                let cnt_m = self.b.binop(BinOp::And, self.ty_u32, bit_cnt, c_1f);
                let r = if name == "v_bfe_u32" {
                    self.b.bitfield_u_extract(self.ty_u32, base, off_m, cnt_m)
                } else {
                    let s = self.b.bitcast(self.ty_i32, base);
                    let e = self.b.bitfield_s_extract(self.ty_i32, s, off_m, cnt_m);
                    self.b.bitcast(self.ty_u32, e)
                };
                self.write_u32(offset, dst, r)
            }
            "v_bfi_b32" => {
                let mask = self.read_u32(offset, v.src[0])?;
                let a = self.read_u32(offset, v.src[1])?;
                let b = self.read_u32(offset, v.src[2])?;
                let not_m = self.b.unop(UnOp::BitNot, self.ty_u32, mask);
                let lhs = self.b.binop(BinOp::And, self.ty_u32, mask, a);
                let rhs = self.b.binop(BinOp::And, self.ty_u32, not_m, b);
                let r = self.b.binop(BinOp::Or, self.ty_u32, lhs, rhs);
                self.write_u32(offset, dst, r)
            }
            "v_min_u32" | "v_max_u32" | "v_min_i32" | "v_max_i32" => {
                let inst_id = match name {
                    "v_min_u32" => GLSL_UMIN,
                    "v_max_u32" => GLSL_UMAX,
                    "v_min_i32" => GLSL_SMIN,
                    _ => GLSL_SMAX,
                };
                let a = self.read_u32(offset, v.src[0])?;
                let b = self.read_u32(offset, v.src[1])?;
                let r = self.b.ext_inst(self.ty_u32, self.glsl, inst_id, &[a, b]);
                self.write_u32(offset, dst, r)
            }
            "v_not_b32" => {
                let a = self.read_u32(offset, v.src[0])?;
                let r = self.b.unop(UnOp::BitNot, self.ty_u32, a);
                self.write_u32(offset, dst, r)
            }
            "v_add_f32" | "v_sub_f32" | "v_mul_f32" => {
                let op = match name {
                    "v_add_f32" => BinOp::FAdd,
                    "v_sub_f32" => BinOp::FSub,
                    _ => BinOp::FMul,
                };
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.binop(op, self.ty_f32, a, b);
                self.write_f32(offset, dst, r)
            }
            "v_subrev_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.binop(BinOp::FSub, self.ty_f32, b, a);
                self.write_f32(offset, dst, r)
            }
            "v_min_f32" | "v_max_f32" => {
                let inst_id = if name == "v_min_f32" { GLSL_FMIN } else { GLSL_FMAX };
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, inst_id, &[a, b]);
                self.write_f32(offset, dst, r)
            }
            "v_med3_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let c = self.read_f32(offset, v.src[2], abs(2), neg(2))?;
                let min_ab = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMIN, &[a, b]);
                let max_ab = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMAX, &[a, b]);
                let hi = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMIN, &[max_ab, c]);
                let r = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMAX, &[min_ab, hi]);
                self.write_f32(offset, dst, r)
            }
            "v_rcp_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let r = self.b.binop(BinOp::FDiv, self.ty_f32, self.c_1_0_f32, a);
                self.write_f32(offset, dst, r)
            }
            "v_rsq_f32" | "v_sqrt_f32" | "v_floor_f32" | "v_ceil_f32" | "v_trunc_f32"
            | "v_fract_f32" | "v_sin_f32" | "v_cos_f32" | "v_exp_f32" | "v_log_f32" => {
                let inst_id = match name {
                    "v_rsq_f32" => GLSL_INVERSE_SQRT,
                    "v_sqrt_f32" => GLSL_SQRT,
                    "v_floor_f32" => GLSL_FLOOR,
                    "v_ceil_f32" => GLSL_CEIL,
                    "v_trunc_f32" => GLSL_TRUNC,
                    "v_fract_f32" => GLSL_FRACT,
                    "v_sin_f32" => GLSL_SIN,
                    "v_cos_f32" => GLSL_COS,
                    "v_exp_f32" => GLSL_EXP2,
                    _ => GLSL_LOG2,
                };
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, inst_id, &[a]);
                self.write_f32(offset, dst, r)
            }
            "v_fma_f32" | "v_mad_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let c = self.read_f32(offset, v.src[2], abs(2), neg(2))?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMA, &[a, b, c]);
                self.write_f32(offset, dst, r)
            }
            "v_fmac_f32" | "v_fmac_legacy_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let b = self.read_f32(offset, v.src[1], abs(1), neg(1))?;
                let c = self.read_f32(offset, dst, false, false)?;
                let r = self.b.ext_inst(self.ty_f32, self.glsl, GLSL_FMA, &[a, b, c]);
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
            "v_cvt_i32_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let si = self.b.convert_f_to_s(self.ty_i32, a);
                let bits = self.b.bitcast(self.ty_u32, si);
                self.write_u32(offset, dst, bits)
            }
            "v_cvt_f32_f16" => {
                let bits = self.read_u32(offset, v.src[0])?;
                let pair = self
                    .b
                    .ext_inst(self.ty_v2f32, self.glsl, GLSL_UNPACK_HALF2X16, &[bits]);
                let lo = self.b.composite_extract(self.ty_f32, pair, 0);
                self.write_f32(offset, dst, lo)
            }
            "v_cvt_f16_f32" => {
                let a = self.read_f32(offset, v.src[0], abs(0), neg(0))?;
                let c0 = self.b.const_f32(self.ty_f32, 0.0);
                let pair = self.b.composite_construct(self.ty_v2f32, &[a, c0]);
                let packed = self
                    .b
                    .ext_inst(self.ty_u32, self.glsl, GLSL_PACK_HALF2X16, &[pair]);
                self.write_u32(offset, dst, packed)
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_ds(
        &mut self,
        offset: usize,
        name: &str,
        dst: Option<Operand>,
        addr: Option<Operand>,
        data: &[Operand],
        offset0: u8,
        offset1: u8,
    ) -> Result<(), ShaderError> {
        let Some(var_lds) = self.var_lds else {
            return Err(ShaderError::Unsupported {
                offset,
                what: "lds variable uninitialized",
            });
        };
        let ty_ptr_wg_u32 = self.ty_ptr_wg_u32.unwrap();
        let addr_op = addr.ok_or(ShaderError::Unsupported {
            offset,
            what: "ds op without addr",
        })?;
        let base_bytes = self.read_u32(offset, addr_op)?;
        let c_2 = self.b.const_u32(self.ty_u32, 2);
        let c_lds_mask = self.b.const_u32(self.ty_u32, LDS_WORDS - 1);

        let lds_ptr_at = |this: &mut Self, byte_off: u32| -> Id {
            let off_const = this.b.const_u32(this.ty_u32, byte_off);
            let sum = this.b.binop(BinOp::IAdd, this.ty_u32, base_bytes, off_const);
            let word = this.b.binop(BinOp::LShr, this.ty_u32, sum, c_2);
            let wrapped = this.b.binop(BinOp::And, this.ty_u32, word, c_lds_mask);
            this.b.access_chain(ty_ptr_wg_u32, var_lds, &[wrapped])
        };

        match name {
            "ds_write_b32" => {
                let ptr = lds_ptr_at(self, u32::from(offset0));
                let val = self.read_u32(offset, data[0])?;
                self.b.store(ptr, val);
                Ok(())
            }
            "ds_write2_b32" => {
                let p0 = lds_ptr_at(self, u32::from(offset0) * 4);
                let v0 = self.read_u32(offset, data[0])?;
                self.b.store(p0, v0);
                let p1 = lds_ptr_at(self, u32::from(offset1) * 4);
                let v1 = self.read_u32(offset, data[1])?;
                self.b.store(p1, v1);
                Ok(())
            }
            "ds_read_b32" => {
                let dst = dst.ok_or(ShaderError::Unsupported {
                    offset,
                    what: "ds_read_b32 without dst",
                })?;
                let ptr = lds_ptr_at(self, u32::from(offset0));
                let val = self.b.load(self.ty_u32, ptr);
                self.write_u32(offset, dst, val)
            }
            "ds_read2_b32" => {
                let Operand::Vector { reg, .. } = dst.ok_or(ShaderError::Unsupported {
                    offset,
                    what: "ds_read2_b32 without dst",
                })?
                else {
                    return Err(ShaderError::Unsupported {
                        offset,
                        what: "non-vgpr ds_read2 dst",
                    });
                };
                let p0 = lds_ptr_at(self, u32::from(offset0) * 4);
                let v0 = self.b.load(self.ty_u32, p0);
                self.write_u32(offset, Operand::Vector { reg, dwords: 1 }, v0)?;
                let p1 = lds_ptr_at(self, u32::from(offset1) * 4);
                let v1 = self.b.load(self.ty_u32, p1);
                self.write_u32(
                    offset,
                    Operand::Vector {
                        reg: reg.saturating_add(1),
                        dwords: 1,
                    },
                    v1,
                )
            }
            _ => Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_global(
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

        if let Some(atom_op) = match name {
            "global_atomic_swap" => Some(AtomicOp::Exchange),
            "global_atomic_add" => Some(AtomicOp::IAdd),
            "global_atomic_sub" => Some(AtomicOp::ISub),
            "global_atomic_smin" => Some(AtomicOp::SMin),
            "global_atomic_umin" => Some(AtomicOp::UMin),
            "global_atomic_smax" => Some(AtomicOp::SMax),
            "global_atomic_umax" => Some(AtomicOp::UMax),
            "global_atomic_and" => Some(AtomicOp::And),
            "global_atomic_or" => Some(AtomicOp::Or),
            "global_atomic_xor" => Some(AtomicOp::Xor),
            _ => None,
        } {
            let data_op = data.ok_or(ShaderError::Unsupported {
                offset,
                what: "atomic without data",
            })?;
            let val = self.read_u32(offset, data_op)?;
            let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, eff_addr);
            let scope = self.b.const_u32(self.ty_u32, SCOPE_DEVICE);
            let sem = self.b.const_u32(self.ty_u32, MEM_SEM_NONE);
            let old = self.b.atomic_rmw(atom_op, self.ty_u32, ptr, scope, sem, val);
            if let Some(d) = dst {
                return self.write_u32(offset, d, old);
            }
            return Ok(());
        }

        let load_count = match name {
            "global_load_dword" | "flat_load_dword" => Some(1u8),
            "global_load_dwordx2" | "flat_load_dwordx2" => Some(2u8),
            "global_load_dwordx3" | "flat_load_dwordx3" => Some(3u8),
            "global_load_dwordx4" | "flat_load_dwordx4" => Some(4u8),
            _ => None,
        };
        if let Some(count) = load_count {
            let dst_op = dst.ok_or(ShaderError::Unsupported {
                offset,
                what: "global_load without dst",
            })?;
            if count == 1 {
                let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, eff_addr);
                let val = self.b.load_aligned(self.ty_u32, ptr, 4);
                return self.write_u32(offset, dst_op, val);
            }
            let Operand::Vector { reg, .. } = dst_op else {
                return Err(ShaderError::Unsupported {
                    offset,
                    what: "non-vgpr global_load dst",
                });
            };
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
            return Ok(());
        }

        let store_count = match name {
            "global_store_dword" | "flat_store_dword" => Some(1u8),
            "global_store_dwordx2" | "flat_store_dwordx2" => Some(2u8),
            "global_store_dwordx3" | "flat_store_dwordx3" => Some(3u8),
            "global_store_dwordx4" | "flat_store_dwordx4" => Some(4u8),
            _ => None,
        };
        if let Some(count) = store_count {
            let data_op = data.ok_or(ShaderError::Unsupported {
                offset,
                what: "global_store without data",
            })?;
            if count == 1 {
                let val = self.read_u32(offset, data_op)?;
                let ptr = self.b.convert_u_to_ptr(self.ty_ptr_psb_u32, eff_addr);
                self.b.store_aligned(ptr, val, 4);
                return Ok(());
            }
            let Operand::Vector { reg, .. } = data_op else {
                return Err(ShaderError::Unsupported {
                    offset,
                    what: "non-vgpr global_store data",
                });
            };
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
            return Ok(());
        }

        Err(ShaderError::Unsupported {
            offset,
            what: name_static(name),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_image(
        &mut self,
        offset: usize,
        name: &str,
        data: Operand,
        addr: &[Operand],
        rsrc: Operand,
        a16: bool,
        d16: bool,
        tfe: bool,
        lwe: bool,
    ) -> Result<(), ShaderError> {
        if !matches!(name, "image_bvh_intersect_ray" | "image_bvh64_intersect_ray") {
            return Err(ShaderError::Unsupported {
                offset,
                what: name_static(name),
            });
        }
        if a16 || d16 || tfe || lwe {
            return Err(ShaderError::Unsupported {
                offset,
                what: "16-bit or tfe/lwe bvh image op",
            });
        }
        let radv_bvh64 = self.radv_bvh64.ok_or(ShaderError::Unsupported {
            offset,
            what: "RADV.bvh64 ext inst missing",
        })?;
        let wide = name == "image_bvh64_intersect_ray";
        let mut regs: Vec<u8> = Vec::new();
        for &a in addr {
            if let Operand::Vector { reg, dwords } = a {
                for k in 0..dwords {
                    regs.push(reg.saturating_add(k));
                }
            }
        }
        let expected = if wide { 12 } else { 11 };
        if regs.len() != expected {
            return Err(ShaderError::Unsupported {
                offset,
                what: "bvh intersect ray operand count",
            });
        }
        let Operand::Scalar { code: sbase, .. } = rsrc else {
            return Err(ShaderError::Unsupported {
                offset,
                what: "bvh rsrc not in sgpr",
            });
        };
        let Operand::Vector { reg: dst_reg, .. } = data else {
            return Err(ShaderError::Unsupported {
                offset,
                what: "bvh dst not in vgpr",
            });
        };

        let mut dw = [self.c_0_u32; 4];
        for (i, slot) in dw.iter_mut().enumerate() {
            *slot = self.read_u32(
                offset,
                Operand::Scalar {
                    code: sbase.saturating_add(i as u8),
                    dwords: 1,
                },
            )?;
        }
        let desc = self.b.composite_construct(self.ty_v4u32, &dw);

        let mut ops = Vec::with_capacity(regs.len());
        for &r in &regs {
            ops.push(self.read_u32(offset, Operand::Vector { reg: r, dwords: 1 })?);
        }
        let ptr_lo = ops[0];
        let ptr_hi = if wide { ops[1] } else { self.c_0_u32 };
        let node_ptr = self.b.composite_construct(self.ty_v2u32, &[ptr_lo, ptr_hi]);
        let f_start = 1 + usize::from(wide);
        let f = |this: &mut Self, idx: usize| this.b.bitcast(this.ty_f32, ops[f_start + idx]);
        let tmax = f(self, 0);
        let (ox, oy, oz) = (f(self, 1), f(self, 2), f(self, 3));
        let (dx, dy, dz) = (f(self, 4), f(self, 5), f(self, 6));
        let (ix, iy, iz) = (f(self, 7), f(self, 8), f(self, 9));
        let origin = self.b.composite_construct(self.ty_v3f32, &[ox, oy, oz]);
        let dir = self.b.composite_construct(self.ty_v3f32, &[dx, dy, dz]);
        let inv_dir = self.b.composite_construct(self.ty_v3f32, &[ix, iy, iz]);

        let result =
            self.b
                .ext_inst_radv_bvh64(radv_bvh64, self.ty_v4u32, desc, node_ptr, tmax, origin, dir, inv_dir);
        for comp in 0..4u32 {
            let val = self.b.composite_extract(self.ty_u32, result, comp);
            self.write_u32(
                offset,
                Operand::Vector {
                    reg: dst_reg.saturating_add(comp as u8),
                    dwords: 1,
                },
                val,
            )?;
        }
        Ok(())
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
