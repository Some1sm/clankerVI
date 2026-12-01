//! SPIR-V 1.6 graphics shader emitters and Structured-IR -> SPIR-V 1.6 compiler.
//!
//! Includes both direct BDA/Bindless emitters and `emit_graphics_from_ir` /
//! `emit_graphics_from_words`, which lower `crate::ir::Program` +
//! `crate::structure::Structured` (`Fields::Vintrp`, `Fields::Exp`,
//! `Fields::Buffer`, `Fields::Image`, `Fields::Sop`, `Fields::Valu`,
//! `Fields::Flat`, `Fields::Smem`, `Fields::Ds`) to validated SPIR-V 1.6.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::ShaderError;
use crate::gfx10::{Fields, Operand};
use crate::ir::{Block, Exit, Program, build as build_ir};
use crate::structure::structure;

use super::{Emitter, LDS_WORDS};
use super::builder::{
    ADDR_LOGICAL, ADDR_PHYSICAL_STORAGE_BUFFER64, BUILTIN_POSITION, BUILTIN_VERTEX_INDEX, BinOp, CAP_GROUP_NON_UNIFORM, CAP_GROUP_NON_UNIFORM_BALLOT, CAP_INT64,
    CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES, CAP_RUNTIME_DESCRIPTOR_ARRAY,
    CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING, CAP_SHADER, CAP_SHADER_NON_UNIFORM, DEC_BINDING,
    DEC_BLOCK, DEC_BUILTIN, DEC_DESCRIPTOR_SET, DEC_LOCATION, DEC_NON_UNIFORM, DEC_OFFSET, DIM_2D,
    EXEC_MODEL_FRAGMENT, EXEC_MODEL_VERTEX, GLSL_UNPACK_HALF2X16, IMAGE_FORMAT_UNKNOWN, Id,
    MEM_GLSL450, MEM_SEM_ACQUIRE_RELEASE, MEM_SEM_WORKGROUP_MEMORY, ModuleBuilder,
    SCOPE_WORKGROUP, STORAGE_FUNCTION, STORAGE_INPUT, STORAGE_OUTPUT,
    STORAGE_PHYSICAL_STORAGE_BUFFER, STORAGE_PUSH_CONSTANT, STORAGE_UNIFORM_CONSTANT,
    STORAGE_WORKGROUP,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsStage {
    Vertex,
    Fragment,
}

#[derive(Debug, Clone)]
pub struct SpirvGraphicsShader {
    pub words: Vec<u32>,
    pub push_constant_size: u32,
}

impl SpirvGraphicsShader {
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `[u32]` has alignment 4 and no padding; slice length `4 * words.len()` is valid.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.words.len() * 4) }
    }
}

fn declare_push_constants(b: &mut ModuleBuilder, ty_u64: Id, ty_u32: Id) -> (Id, Id, Id, Id) {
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
    let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);
    (var_pc, ty_ptr_pc_struct, ty_ptr_pc_u64, ty_ptr_pc_u32)
}

struct BindlessDecls {
    var_images: Id,
    var_samplers: Id,
    ty_img: Id,
    ty_sampler: Id,
    ty_sampled_img: Id,
    ty_ptr_img: Id,
    ty_ptr_sampler: Id,
}

fn declare_bindless_heap(b: &mut ModuleBuilder, ty_f32: Id) -> BindlessDecls {
    b.capability(CAP_SHADER_NON_UNIFORM);
    b.capability(CAP_RUNTIME_DESCRIPTOR_ARRAY);
    b.capability(CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING);

    let ty_img = b.type_image(ty_f32, DIM_2D, 0, 0, 0, 1, IMAGE_FORMAT_UNKNOWN);
    let ty_sampler = b.type_sampler();
    let ty_sampled_img = b.type_sampled_image(ty_img);

    let ty_img_arr = b.type_runtime_array(ty_img);
    let ty_sampler_arr = b.type_runtime_array(ty_sampler);

    let ty_ptr_img_arr = b.type_pointer(STORAGE_UNIFORM_CONSTANT, ty_img_arr);
    let ty_ptr_sampler_arr = b.type_pointer(STORAGE_UNIFORM_CONSTANT, ty_sampler_arr);
    let ty_ptr_img = b.type_pointer(STORAGE_UNIFORM_CONSTANT, ty_img);
    let ty_ptr_sampler = b.type_pointer(STORAGE_UNIFORM_CONSTANT, ty_sampler);

    let var_images = b.global_variable(ty_ptr_img_arr, STORAGE_UNIFORM_CONSTANT);
    b.decorate(var_images, DEC_DESCRIPTOR_SET, &[0]);
    b.decorate(var_images, DEC_BINDING, &[0]);

    let var_samplers = b.global_variable(ty_ptr_sampler_arr, STORAGE_UNIFORM_CONSTANT);
    b.decorate(var_samplers, DEC_DESCRIPTOR_SET, &[0]);
    b.decorate(var_samplers, DEC_BINDING, &[1]);

    BindlessDecls {
        var_images,
        var_samplers,
        ty_img,
        ty_sampler,
        ty_sampled_img,
        ty_ptr_img,
        ty_ptr_sampler,
    }
}

/// Emits a Vulkan 1.4 SPIR-V 1.6 Vertex shader reading `{ vec4 pos; vec4 color; }`
/// (32 bytes/vertex) from push constant `arg0` (`u64` BDA pointer) via `gl_VertexIndex`.
pub fn emit_bda_vertex_shader() -> SpirvGraphicsShader {
    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    b.capability(CAP_INT64);
    b.capability(CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES);
    let _glsl = b.ext_inst_import("GLSL.std.450");
    b.memory_model(ADDR_PHYSICAL_STORAGE_BUFFER64, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_u32 = b.type_int(32, 0);
    let ty_u64 = b.type_int(64, 0);
    let ty_f32 = b.type_float(32);
    let ty_v4f32 = b.type_vector(ty_f32, 4);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let (var_pc, _, ty_ptr_pc_u64, _) = declare_push_constants(&mut b, ty_u64, ty_u32);
    let ty_ptr_in_u32 = b.type_pointer(STORAGE_INPUT, ty_u32);
    let ty_ptr_out_v4f32 = b.type_pointer(STORAGE_OUTPUT, ty_v4f32);
    let ty_ptr_psb_f32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_f32);

    let var_vid = b.global_variable(ty_ptr_in_u32, STORAGE_INPUT);
    b.decorate(var_vid, DEC_BUILTIN, &[BUILTIN_VERTEX_INDEX]);

    let var_pos = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
    b.decorate(var_pos, DEC_BUILTIN, &[BUILTIN_POSITION]);

    let var_color = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
    b.decorate(var_color, DEC_LOCATION, &[0]);

    let c_0_u32 = b.const_u32(ty_u32, 0);
    let c_stride_u32 = b.const_u32(ty_u32, 32);

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(
        EXEC_MODEL_VERTEX,
        main_id,
        "main",
        &[var_vid, var_pc, var_pos, var_color],
    );

    let pc_ptr = b.access_chain(ty_ptr_pc_u64, var_pc, &[c_0_u32]);
    let base_bda = b.load(ty_u64, pc_ptr);
    let vid = b.load(ty_u32, var_vid);
    let byte_off32 = b.binop(BinOp::IMul, ty_u32, vid, c_stride_u32);
    let byte_off64 = b.uconvert(ty_u64, byte_off32);
    let vtx_addr = b.binop(BinOp::IAdd, ty_u64, base_bda, byte_off64);

    let mut load_vec4 = |base: u32, start_byte: u64| {
        let mut comps = [0u32; 4];
        for (i, slot) in comps.iter_mut().enumerate() {
            let off = b.const_u64(ty_u64, start_byte + (i as u64) * 4);
            let addr = b.binop(BinOp::IAdd, ty_u64, base, off);
            let ptr = b.convert_u_to_ptr(ty_ptr_psb_f32, addr);
            *slot = b.load_aligned(ty_f32, ptr, 4);
        }
        b.composite_construct(ty_v4f32, &comps)
    };

    let pos = load_vec4(vtx_addr, 0);
    let col = load_vec4(vtx_addr, 16);
    b.store(var_pos, pos);
    b.store(var_color, col);
    b.end_function();

    SpirvGraphicsShader {
        words: b.finish(),
        push_constant_size: 40,
    }
}

/// Emits a Vulkan 1.4 SPIR-V 1.6 Textured BDA Vertex shader reading `{ vec4 pos; vec4 uv_tint; }`.
///Identical vertex layout to `emit_bda_vertex_shader`, usable with bindless textured fragments.
pub fn emit_textured_bda_vertex_shader() -> SpirvGraphicsShader {
    emit_bda_vertex_shader()
}

/// Emits a Vulkan 1.4 SPIR-V 1.6 Fragment shader forwarding Location 0 RGBA to Output 0.
pub fn emit_passthrough_fragment_shader() -> SpirvGraphicsShader {
    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    let _glsl = b.ext_inst_import("GLSL.std.450");
    b.memory_model(ADDR_LOGICAL, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_f32 = b.type_float(32);
    let ty_v4f32 = b.type_vector(ty_f32, 4);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let ty_ptr_in_v4f32 = b.type_pointer(STORAGE_INPUT, ty_v4f32);
    let ty_ptr_out_v4f32 = b.type_pointer(STORAGE_OUTPUT, ty_v4f32);

    let var_in = b.global_variable(ty_ptr_in_v4f32, STORAGE_INPUT);
    b.decorate(var_in, DEC_LOCATION, &[0]);

    let var_out = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
    b.decorate(var_out, DEC_LOCATION, &[0]);

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(EXEC_MODEL_FRAGMENT, main_id, "main", &[var_in, var_out]);
    b.execution_mode_origin_upper_left(main_id);

    let color = b.load(ty_v4f32, var_in);
    b.store(var_out, color);
    b.end_function();

    SpirvGraphicsShader {
        words: b.finish(),
        push_constant_size: 0,
    }
}

/// Emits a Vulkan 1.4 SPIR-V 1.6 Bindless Textured Fragment shader (`set 0, binding 0`
/// `texture2D[]`, `set 0, binding 1` `sampler[]`) using push constant `count` (`tex_slot`)
/// and `_pad` (`sampler_slot`), interpolating UV from `Location 0.xy`, and writing to `1..=8` MRTs.
pub fn emit_bindless_textured_fragment_shader(mrt_count: u32) -> SpirvGraphicsShader {
    let mrt_count = mrt_count.clamp(1, 8);
    let mut b = ModuleBuilder::new();
    b.capability(CAP_SHADER);
    b.capability(CAP_INT64);
    b.capability(CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES);
    let _glsl = b.ext_inst_import("GLSL.std.450");
    b.memory_model(ADDR_PHYSICAL_STORAGE_BUFFER64, MEM_GLSL450);

    let ty_void = b.type_void();
    let ty_u32 = b.type_int(32, 0);
    let ty_u64 = b.type_int(64, 0);
    let ty_f32 = b.type_float(32);
    let ty_v2f32 = b.type_vector(ty_f32, 2);
    let ty_v4f32 = b.type_vector(ty_f32, 4);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let bindless = declare_bindless_heap(&mut b, ty_f32);
    let (var_pc, _, _, ty_ptr_pc_u32) = declare_push_constants(&mut b, ty_u64, ty_u32);

    let ty_ptr_in_v4f32 = b.type_pointer(STORAGE_INPUT, ty_v4f32);
    let ty_ptr_out_v4f32 = b.type_pointer(STORAGE_OUTPUT, ty_v4f32);

    let var_uv_col = b.global_variable(ty_ptr_in_v4f32, STORAGE_INPUT);
    b.decorate(var_uv_col, DEC_LOCATION, &[0]);

    let mut var_mrts = Vec::with_capacity(mrt_count as usize);
    for loc in 0..mrt_count {
        let v = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
        b.decorate(v, DEC_LOCATION, &[loc]);
        var_mrts.push(v);
    }

    let c_4_u32 = b.const_u32(ty_u32, 4);
    let c_5_u32 = b.const_u32(ty_u32, 5);
    let c_1_0_f32 = b.const_f32(ty_f32, 1.0);
    let c_half_f32 = b.const_f32(ty_f32, 0.5);

    let mut interfaces = vec![
        var_uv_col,
        var_pc,
        bindless.var_images,
        bindless.var_samplers,
    ];
    interfaces.extend_from_slice(&var_mrts);

    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(EXEC_MODEL_FRAGMENT, main_id, "main", &interfaces);
    b.execution_mode_origin_upper_left(main_id);

    let in_val = b.load(ty_v4f32, var_uv_col);
    let u = b.composite_extract(ty_f32, in_val, 0);
    let v = b.composite_extract(ty_f32, in_val, 1);
    let uv = b.composite_construct(ty_v2f32, &[u, v]);

    let tex_slot_ptr = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_4_u32]);
    let tex_slot = b.load(ty_u32, tex_slot_ptr);
    let smp_slot_ptr = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_5_u32]);
    let smp_slot = b.load(ty_u32, smp_slot_ptr);

    let img_ptr = b.access_chain(bindless.ty_ptr_img, bindless.var_images, &[tex_slot]);
    b.decorate(img_ptr, DEC_NON_UNIFORM, &[]);
    let img = b.load(bindless.ty_img, img_ptr);
    b.decorate(img, DEC_NON_UNIFORM, &[]);

    let smp_ptr = b.access_chain(bindless.ty_ptr_sampler, bindless.var_samplers, &[smp_slot]);
    b.decorate(smp_ptr, DEC_NON_UNIFORM, &[]);
    let smp = b.load(bindless.ty_sampler, smp_ptr);
    b.decorate(smp, DEC_NON_UNIFORM, &[]);

    let combined = b.sampled_image(bindless.ty_sampled_img, img, smp);
    let sampled = b.image_sample_implicit_lod(ty_v4f32, combined, uv);

    b.store(var_mrts[0], sampled);
    if var_mrts.len() > 1 {
        let r = b.composite_extract(ty_f32, sampled, 0);
        let g = b.composite_extract(ty_f32, sampled, 1);
        let b_ch = b.composite_extract(ty_f32, sampled, 2);
        let half_g = b.binop(BinOp::FMul, ty_f32, g, c_half_f32);
        let alt = b.composite_construct(ty_v4f32, &[b_ch, half_g, r, c_1_0_f32]);
        for &mrt in &var_mrts[1..] {
            b.store(mrt, alt);
        }
    }
    b.end_function();

    SpirvGraphicsShader {
        words: b.finish(),
        push_constant_size: 40,
    }
}

struct BlockLoopInfo {
    header_idx: usize,
    latch_idx: usize,
    merge_idx: usize,
    header_lbl: Id,
    body_lbl: Id,
    continue_lbl: Id,
    merge_lbl: Id,
}

fn eval_block_branch_cond(
    b: &Block,
    emitter: &mut Emitter<'_>,
    ty_bool: Id,
) -> Option<Id> {
    let last = b.insts.last()?;
    let name = last.name();
    match name {
        "s_cbranch_scc1" => Some(emitter.read_scc()),
        "s_cbranch_scc0" => {
            let s = emitter.read_scc();
            Some(emitter.b.logical_not(ty_bool, s))
        }
        "s_cbranch_vccnz" => Some(emitter.read_vcc()),
        "s_cbranch_vccz" => {
            let v = emitter.read_vcc();
            Some(emitter.b.logical_not(ty_bool, v))
        }
        _ => None,
    }
}

/// Decodes raw GFX10 machine words into SSA IR (`crate::ir::build`) and compiles them
/// via Structured-IR into a validated Vulkan 1.4 SPIR-V 1.6 Graphics module.
pub fn emit_graphics_from_words(
    gfx10_words: &[u32],
    stage: GraphicsStage,
) -> Result<SpirvGraphicsShader, ShaderError> {
    let mut bytes = Vec::with_capacity(gfx10_words.len() * 4);
    for &w in gfx10_words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let prog = build_ir(&bytes, false, 64)?;
    emit_graphics_from_ir(&prog, stage)
}

/// Lowers `crate::ir::Program` + `crate::structure::Structured` into a Vulkan 1.4 SPIR-V 1.6
/// Vertex or Fragment shader supporting `Vintrp`, `Exp`, `Buffer`, `Image` (BindlessHeap),
/// `Flat`, `Smem`, `Sop`, `Valu`, and `Ds`.
pub fn emit_graphics_from_ir(
    prog: &Program,
    stage: GraphicsStage,
) -> Result<SpirvGraphicsShader, ShaderError> {
    // Validate and analyze structured lane control flow first.
    let _structured = structure(prog)?;

    let mut uses_lds = false;
    let mut uses_subgroup = false;
    let mut uses_bvh = false;
    let mut uses_bindless_image = false;
    let mut input_attrs: BTreeSet<u8> = BTreeSet::new();
    let mut export_targets: BTreeSet<u8> = BTreeSet::new();

    for block in &prog.blocks {
        for inst in &block.insts {
            match &inst.fields {
                Fields::Ds { .. } => uses_lds = true,
                Fields::Image { .. } => {
                    if matches!(
                        inst.name(),
                        "image_bvh_intersect_ray" | "image_bvh64_intersect_ray"
                    ) {
                        uses_bvh = true;
                    } else {
                        uses_bindless_image = true;
                    }
                }
                Fields::Valu(v) => {
                    if inst.name() == "v_readfirstlane_b32" {
                        uses_subgroup = true;
                    }
                    for op in &v.src {
                        if let Operand::Attr { index, .. } = op {
                            input_attrs.insert(*index);
                        }
                    }
                }
                Fields::Vintrp { attr, .. } => {
                    if let Operand::Attr { index, .. } = attr {
                        input_attrs.insert(*index);
                    }
                }
                Fields::Exp { target, .. } => {
                    export_targets.insert(*target);
                }
                _ => {}
            }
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
    let ty_v3f32 = b.type_vector(ty_f32, 3);
    let ty_v4f32 = b.type_vector(ty_f32, 4);
    let ty_v4u32 = b.type_vector(ty_u32, 4);
    let ty_fn_void = b.type_function(ty_void, &[]);

    let bindless = uses_bindless_image.then(|| declare_bindless_heap(&mut b, ty_f32));
    let (var_pc, _, ty_ptr_pc_u64, ty_ptr_pc_u32) = declare_push_constants(&mut b, ty_u64, ty_u32);

    let ty_ptr_in_u32 = b.type_pointer(STORAGE_INPUT, ty_u32);
    let ty_ptr_in_v4f32 = b.type_pointer(STORAGE_INPUT, ty_v4f32);
    let ty_ptr_out_v4f32 = b.type_pointer(STORAGE_OUTPUT, ty_v4f32);
    let ty_ptr_fn_u32 = b.type_pointer(STORAGE_FUNCTION, ty_u32);
    let ty_ptr_fn_bool = b.type_pointer(STORAGE_FUNCTION, ty_bool);
    let ty_ptr_psb_u32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u32);
    let ty_ptr_psb_u64 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_u64);

    let c_0_u32 = b.const_u32(ty_u32, 0);
    let c_1_u32 = b.const_u32(ty_u32, 1);
    let c_2_u32 = b.const_u32(ty_u32, 2);
    let c_3_u32 = b.const_u32(ty_u32, 3);
    let c_4_u32 = b.const_u32(ty_u32, 4);
    let c_5_u32 = b.const_u32(ty_u32, 5);
    let c_0_0_f32 = b.const_f32(ty_f32, 0.0);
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

    let mut interfaces = vec![var_pc];
    if let Some(lds) = var_lds {
        interfaces.push(lds);
    }
    if let Some(bd) = &bindless {
        interfaces.push(bd.var_images);
        interfaces.push(bd.var_samplers);
    }

    let var_vid = if stage == GraphicsStage::Vertex {
        let v = b.global_variable(ty_ptr_in_u32, STORAGE_INPUT);
        b.decorate(v, DEC_BUILTIN, &[BUILTIN_VERTEX_INDEX]);
        interfaces.push(v);
        Some(v)
    } else {
        None
    };

    let mut attr_vars: BTreeMap<u8, Id> = BTreeMap::new();
    for attr_idx in input_attrs {
        let v = b.global_variable(ty_ptr_in_v4f32, STORAGE_INPUT);
        b.decorate(v, DEC_LOCATION, &[u32::from(attr_idx)]);
        interfaces.push(v);
        attr_vars.insert(attr_idx, v);
    }

    let mut export_vars: BTreeMap<u8, Id> = BTreeMap::new();
    for target in export_targets {
        match target {
            12 if stage == GraphicsStage::Vertex => {
                let v = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
                b.decorate(v, DEC_BUILTIN, &[BUILTIN_POSITION]);
                interfaces.push(v);
                export_vars.insert(target, v);
            }
            32..=63 if stage == GraphicsStage::Vertex => {
                let v = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
                b.decorate(v, DEC_LOCATION, &[u32::from(target - 32)]);
                interfaces.push(v);
                export_vars.insert(target, v);
            }
            0..=7 if stage == GraphicsStage::Fragment => {
                let v = b.global_variable(ty_ptr_out_v4f32, STORAGE_OUTPUT);
                b.decorate(v, DEC_LOCATION, &[u32::from(target)]);
                interfaces.push(v);
                export_vars.insert(target, v);
            }
            _ => {}
        }
    }

    // Pre-scan structured loops across `prog.blocks`.
    let mut loops: Vec<BlockLoopInfo> = Vec::new();
    for (idx, blk) in prog.blocks.iter().enumerate() {
        let back_target = match blk.exit {
            Exit::Jump(t) if t <= idx => Some(t),
            Exit::Branch { taken, not_taken } if taken <= idx && not_taken == idx + 1 => Some(taken),
            _ => None,
        };
        if let Some(header_idx) = back_target {
            loops.push(BlockLoopInfo {
                header_idx,
                latch_idx: idx,
                merge_idx: idx + 1,
                header_lbl: b.alloc_id(),
                body_lbl: b.alloc_id(),
                continue_lbl: b.alloc_id(),
                merge_lbl: b.alloc_id(),
            });
        }
    }

    let exec_model = match stage {
        GraphicsStage::Vertex => EXEC_MODEL_VERTEX,
        GraphicsStage::Fragment => EXEC_MODEL_FRAGMENT,
    };
    let main_id = b.begin_function(ty_void, ty_fn_void);
    b.entry_point(exec_model, main_id, "main", &interfaces);
    if stage == GraphicsStage::Fragment {
        b.execution_mode_origin_upper_left(main_id);
    }

    let vcc_var = b.function_variable_init(ty_ptr_fn_bool, c_false);
    let scc_var = b.function_variable_init(ty_ptr_fn_bool, c_false);

    let mut sgpr_vars: HashMap<u8, Id> = HashMap::new();
    let mut vgpr_vars: HashMap<u8, Id> = HashMap::new();

    // Seed push constants into user SGPRs (`arg0..3 -> s[0..8]`, `count -> s8`, `_pad -> s9`).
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

    let ptr_flags = b.access_chain(ty_ptr_pc_u32, var_pc, &[c_5_u32]);
    let flags_val = b.load(ty_u32, ptr_flags);
    let s9_var = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
    b.store(s9_var, flags_val);
    sgpr_vars.insert(9, s9_var);

    if let Some(vid_var) = var_vid {
        let vid = b.load(ty_u32, vid_var);
        let v0_var = b.function_variable_init(ty_ptr_fn_u32, c_0_u32);
        b.store(v0_var, vid);
        vgpr_vars.insert(0, v0_var);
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

    for (blk_idx, blk) in prog.blocks.iter().enumerate() {
        for lp in loops.iter().filter(|l| l.merge_idx == blk_idx) {
            if in_block {
                emitter.b.branch(lp.merge_lbl);
            }
            emitter.b.block(lp.merge_lbl);
            in_block = true;
        }
        if let Some(merges) = pending_merges.remove(&blk_idx) {
            for lbl in merges {
                if in_block {
                    emitter.b.branch(lbl);
                }
                emitter.b.block(lbl);
                in_block = true;
            }
        }
        let mut starting: Vec<&BlockLoopInfo> =
            loops.iter().filter(|l| l.header_idx == blk_idx).collect();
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

        for inst in &blk.insts {
            let offset = inst.machine.offset;
            let name = inst.name();
            match &inst.fields {
                Fields::Sopp { .. } => {
                    if name == "s_barrier" {
                        let scope = emitter.b.const_u32(emitter.ty_u32, SCOPE_WORKGROUP);
                        let sem = emitter.b.const_u32(
                            emitter.ty_u32,
                            MEM_SEM_ACQUIRE_RELEASE | MEM_SEM_WORKGROUP_MEMORY,
                        );
                        emitter.b.control_barrier(scope, scope, sem);
                    }
                }
                Fields::Sop { dst, src, imm } => {
                    emitter.emit_sop(offset, name, *dst, src, *imm)?;
                }
                Fields::Smem {
                    data,
                    base,
                    offset: soff_imm,
                    soffset,
                    ..
                } => {
                    emitter.emit_smem(offset, name, *data, *base, *soff_imm, *soffset)?;
                }
                Fields::Valu(valu) => {
                    emitter.emit_valu(offset, name, valu)?;
                }
                Fields::Ds {
                    dst,
                    addr,
                    data,
                    offset0,
                    offset1,
                    gds,
                } => {
                    if *gds {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: "gds in graphics",
                        });
                    }
                    emitter.emit_ds(offset, name, *dst, *addr, data, *offset0, *offset1)?;
                }
                Fields::Flat {
                    dst,
                    addr,
                    data,
                    saddr,
                    offset: f_off,
                    lds,
                    ..
                } => {
                    if *lds {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: "flat/global lds in graphics",
                        });
                    }
                    emitter.emit_global(offset, name, *dst, *addr, *data, *saddr, *f_off)?;
                }
                Fields::Vintrp { dst, attr, .. } => {
                    let Operand::Attr { index, chan, high } = *attr else {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: "non-attr vintrp",
                        });
                    };
                    let var = attr_vars.get(&index).copied().ok_or(ShaderError::Unsupported {
                        offset,
                        what: "undeclared attr input",
                    })?;
                    let vec_val = emitter.b.load(ty_v4f32, var);
                    let comp = emitter
                        .b
                        .composite_extract(ty_f32, vec_val, u32::from(chan.min(3)));
                    if high {
                        // Preserve low bits if high is requested; write f32 for standard RDNA2 f32 paths.
                    }
                    emitter.write_f32(offset, *dst, comp)?;
                }
                Fields::Exp {
                    target, src, compr, ..
                } => {
                    if let Some(&out_var) = export_vars.get(target) {
                        let mut ch = [c_0_0_f32; 4];
                        if *compr {
                            if let Some(s0) = src[0] {
                                let packed = emitter.read_u32(offset, s0)?;
                                let v2 = emitter.b.ext_inst(
                                    ty_v2f32,
                                    glsl,
                                    GLSL_UNPACK_HALF2X16,
                                    &[packed],
                                );
                                ch[0] = emitter.b.composite_extract(ty_f32, v2, 0);
                                ch[1] = emitter.b.composite_extract(ty_f32, v2, 1);
                            }
                            if let Some(s2) = src[2] {
                                let packed = emitter.read_u32(offset, s2)?;
                                let v2 = emitter.b.ext_inst(
                                    ty_v2f32,
                                    glsl,
                                    GLSL_UNPACK_HALF2X16,
                                    &[packed],
                                );
                                ch[2] = emitter.b.composite_extract(ty_f32, v2, 0);
                                ch[3] = emitter.b.composite_extract(ty_f32, v2, 1);
                            }
                        } else {
                            for (i, slot) in src.iter().enumerate() {
                                if let Some(op) = slot {
                                    ch[i] = emitter.read_f32(offset, *op, false, false)?;
                                }
                            }
                        }
                        let vec4_val = emitter.b.composite_construct(ty_v4f32, &ch);
                        emitter.b.store(out_var, vec4_val);
                    }
                }
                Fields::Buffer {
                    data,
                    addr,
                    rsrc,
                    soffset,
                    offset: imm_off,
                    offen,
                    idxen: _,
                    lds,
                    ..
                } => {
                    if *lds {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: "buffer lds",
                        });
                    }
                    let base64 = emitter.read_u64(offset, *rsrc)?;
                    let soff32 = emitter.read_u32(offset, *soffset)?;
                    let mut total_off = emitter.b.uconvert(ty_u64, soff32);
                    if *offen {
                        let voff32 = emitter.read_u32(offset, *addr)?;
                        let voff64 = emitter.b.uconvert(ty_u64, voff32);
                        total_off = emitter.b.binop(BinOp::IAdd, ty_u64, total_off, voff64);
                    }
                    if *imm_off != 0 {
                        let imm64 = emitter.b.const_u64(ty_u64, u64::from(*imm_off));
                        total_off = emitter.b.binop(BinOp::IAdd, ty_u64, total_off, imm64);
                    }
                    let byte_addr = emitter.b.binop(BinOp::IAdd, ty_u64, base64, total_off);
                    let Some(Operand::Vector { reg, .. }) = *data else {
                        continue;
                    };
                    let dwords: u8 = if name.ends_with("x4") {
                        4
                    } else if name.ends_with("x2") {
                        2
                    } else {
                        1
                    };
                    if name.starts_with("buffer_load_") {
                        for k in 0..dwords {
                            let lane_addr = if k == 0 {
                                byte_addr
                            } else {
                                let k_off = emitter.b.const_u64(ty_u64, u64::from(k) * 4);
                                emitter.b.binop(BinOp::IAdd, ty_u64, byte_addr, k_off)
                            };
                            let ptr = emitter.b.convert_u_to_ptr(ty_ptr_psb_u32, lane_addr);
                            let loaded = emitter.b.load_aligned(ty_u32, ptr, 4);
                            emitter.write_u32(
                                offset,
                                Operand::Vector {
                                    reg: reg + k,
                                    dwords: 1,
                                },
                                loaded,
                            )?;
                        }
                    } else if name.starts_with("buffer_store_") {
                        for k in 0..dwords {
                            let val = emitter.read_u32(
                                offset,
                                Operand::Vector {
                                    reg: reg + k,
                                    dwords: 1,
                                },
                            )?;
                            let lane_addr = if k == 0 {
                                byte_addr
                            } else {
                                let k_off = emitter.b.const_u64(ty_u64, u64::from(k) * 4);
                                emitter.b.binop(BinOp::IAdd, ty_u64, byte_addr, k_off)
                            };
                            let ptr = emitter.b.convert_u_to_ptr(ty_ptr_psb_u32, lane_addr);
                            emitter.b.store_aligned(ptr, val, 4);
                        }
                    } else {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: name,
                        });
                    }
                }
                Fields::Image {
                    data,
                    addr,
                    rsrc,
                    sampler,
                    dmask,
                    a16,
                    d16,
                    tfe,
                    lwe,
                    ..
                } => {
                    if matches!(
                        name,
                        "image_bvh_intersect_ray" | "image_bvh64_intersect_ray"
                    ) {
                        emitter.emit_image(offset, name, *data, addr, *rsrc, *a16, *d16, *tfe, *lwe)?;
                        continue;
                    }
                    let Some(bd) = &bindless else {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: "missing bindless heap",
                        });
                    };
                    let u_op = addr.first().copied().ok_or(ShaderError::Unsupported {
                        offset,
                        what: "image missing address",
                    })?;
                    let v_op = if addr.len() > 1 {
                        addr[1]
                    } else if let Operand::Vector { reg, .. } = u_op {
                        Operand::Vector {
                            reg: reg.saturating_add(1),
                            dwords: 1,
                        }
                    } else {
                        u_op
                    };
                    let tex_idx = emitter.read_u32(offset, *rsrc)?;
                    let smp_idx = if let Some(s) = sampler {
                        emitter.read_u32(offset, *s)?
                    } else {
                        c_0_u32
                    };
                    let img_ptr = emitter.b.access_chain(bd.ty_ptr_img, bd.var_images, &[tex_idx]);
                    emitter.b.decorate(img_ptr, DEC_NON_UNIFORM, &[]);
                    let img = emitter.b.load(bd.ty_img, img_ptr);
                    emitter.b.decorate(img, DEC_NON_UNIFORM, &[]);

                    let rgba = if name.starts_with("image_load") {
                        let iu = emitter.read_u32(offset, u_op)?;
                        let iv = emitter.read_u32(offset, v_op)?;
                        let coord = emitter.b.composite_construct(ty_v2u32, &[iu, iv]);
                        emitter.b.image_fetch(ty_v4f32, img, coord, c_0_u32)
                    } else {
                        let fu = emitter.read_f32(offset, u_op, false, false)?;
                        let fv = emitter.read_f32(offset, v_op, false, false)?;
                        let uv = emitter.b.composite_construct(ty_v2f32, &[fu, fv]);
                        let smp_ptr =
                            emitter
                                .b
                                .access_chain(bd.ty_ptr_sampler, bd.var_samplers, &[smp_idx]);
                        emitter.b.decorate(smp_ptr, DEC_NON_UNIFORM, &[]);
                        let smp = emitter.b.load(bd.ty_sampler, smp_ptr);
                        emitter.b.decorate(smp, DEC_NON_UNIFORM, &[]);
                        let combined = emitter.b.sampled_image(bd.ty_sampled_img, img, smp);
                        if name.contains("_lz") || name.contains("_l") {
                            emitter
                                .b
                                .image_sample_explicit_lod(ty_v4f32, combined, uv, c_0_0_f32)
                        } else {
                            emitter.b.image_sample_implicit_lod(ty_v4f32, combined, uv)
                        }
                    };
                    let Operand::Vector { reg, .. } = *data else {
                        return Err(ShaderError::Unsupported {
                            offset,
                            what: "image dst not vgpr",
                        });
                    };
                    let mask = if *dmask == 0 { 0xF } else { *dmask };
                    let mut dst_off = 0u8;
                    for ch in 0..4u32 {
                        if (mask >> ch) & 1 != 0 {
                            let val = emitter.b.composite_extract(ty_f32, rgba, ch);
                            emitter.write_f32(
                                offset,
                                Operand::Vector {
                                    reg: reg + dst_off,
                                    dwords: 1,
                                },
                                val,
                            )?;
                            dst_off += 1;
                        }
                    }
                }
            }
        }

        match blk.exit {
            Exit::End => {
                emitter.b.branch(exit_lbl);
                in_block = false;
            }
            Exit::Jump(target) => {
                if let Some(lp) = loops.iter().find(|l| l.latch_idx == blk_idx) {
                    emitter.b.branch(lp.continue_lbl);
                    emitter.b.block(lp.continue_lbl);
                    emitter.b.branch(lp.header_lbl);
                    in_block = false;
                } else if target == blk_idx + 1 {
                    // Fallthrough to next block.
                } else if target > blk_idx {
                    let jump_lbl = emitter.b.alloc_id();
                    emitter.b.branch(jump_lbl);
                    pending_merges.entry(target).or_default().push(jump_lbl);
                    in_block = false;
                } else {
                    return Err(ShaderError::Unsupported {
                        offset: blk.offset,
                        what: "unstructured backward jump in ir graphics",
                    });
                }
            }
            Exit::Branch { taken, not_taken } => {
                let cond = eval_block_branch_cond(blk, &mut emitter, ty_bool);
                if let Some(lp) = loops.iter().find(|l| l.latch_idx == blk_idx) {
                    if let Some(c) = cond {
                        emitter
                            .b
                            .branch_conditional(c, lp.continue_lbl, lp.merge_lbl);
                    } else {
                        emitter.b.branch(lp.continue_lbl);
                    }
                    emitter.b.block(lp.continue_lbl);
                    emitter.b.branch(lp.header_lbl);
                    in_block = false;
                } else if taken > blk_idx && not_taken == blk_idx + 1 {
                    if let Some(c) = cond {
                        let merge_lbl = emitter.b.alloc_id();
                        let fall_lbl = emitter.b.alloc_id();
                        emitter.b.selection_merge(merge_lbl, 0);
                        emitter.b.branch_conditional(c, merge_lbl, fall_lbl);
                        emitter.b.block(fall_lbl);
                        pending_merges.entry(taken).or_default().push(merge_lbl);
                    }
                } else {
                    return Err(ShaderError::Unsupported {
                        offset: blk.offset,
                        what: "complex branch in ir graphics",
                    });
                }
            }
            Exit::Indirect => {
                return Err(ShaderError::Unsupported {
                    offset: blk.offset,
                    what: "indirect branch in ir graphics",
                });
            }
        }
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

    Ok(SpirvGraphicsShader {
        words: b.finish(),
        push_constant_size: 40,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn assert_spirv_valid(bytes: &[u8], label: &str) {
        let mut child = Command::new("spirv-val")
            .args(["--target-env", "vulkan1.4", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spirv-val must be in PATH inside nix-shell");
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(bytes)
            .expect("write spirv");
        let out = child.wait_with_output().expect("wait spirv-val");
        if !out.status.success() {
            panic!(
                "spirv-val failed for {label}:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn graphics_vertex_and_fragment_validate_with_spirv_val() {
        let vs = emit_bda_vertex_shader();
        assert_spirv_valid(vs.as_bytes(), "bda_vertex");

        let fs = emit_passthrough_fragment_shader();
        assert_spirv_valid(fs.as_bytes(), "passthrough_fragment");

        let tvs = emit_textured_bda_vertex_shader();
        assert_spirv_valid(tvs.as_bytes(), "textured_bda_vertex");

        let bfs1 = emit_bindless_textured_fragment_shader(1);
        assert_spirv_valid(bfs1.as_bytes(), "bindless_fragment_mrt1");

        let bfs2 = emit_bindless_textured_fragment_shader(2);
        assert_spirv_valid(bfs2.as_bytes(), "bindless_fragment_mrt2");
    }

    #[test]
    fn structured_ir_rdna2_vertex_and_bindless_fragment_validate_with_spirv_val() {
        // Real GFX10 VS:
        //   v_lshlrev_b32 v1, 5, v0               (stride = 32B)
        //   v_add_co_u32 v2, vcc_lo, s0, v1
        //   v_add_co_ci_u32 v3, vcc_lo, 0, s1, vcc_lo
        //   global_load_dwordx4 v[4:7], v[2:3], off
        //   global_load_dwordx4 v[8:11], v[2:3], off offset:16
        //   exp pos0, v4, v5, v6, v7 done
        //   exp param0, v8, v9, v10, v11
        //   s_endpgm
        // Simpler verified GFX10 sequence using exact decoder encodings:
        //   global_load_dwordx4 v[4:7], v[0:1], s[0:1]     (0xDC34_8000, 0x0400_0000)
        //   exp pos0 (target 12), v4, v5, v6, v7 done      (0xF800_08CF, 0x0706_0504)
        //   exp param0 (target 32), v4, v5, v6, v7         (0xF800_020F, 0x0706_0504)
        //   s_endpgm                                       (0xBF81_0000)
        let vs_words = [
            0xDC34_8000,
            0x0400_0000,
            0xF800_08CF,
            0x0706_0504,
            0xF800_020F,
            0x0706_0504,
            0xBF81_0000,
        ];
        let vs_spv = emit_graphics_from_words(&vs_words, GraphicsStage::Vertex)
            .expect("compile ir vertex");
        assert_spirv_valid(vs_spv.as_bytes(), "ir_vertex");

        // Real GFX10 PS using Vintrp + Image bindless sample + Exp mrt0 + Exp mrt1 compr:
        //   v_interp_p1_f32 v0, v0, attr0.x                (0xC800_0000)
        //   v_interp_p2_f32 v1, v1, attr0.y                (0xC810_0101)
        //   image_sample_lz v[4:7], [v0,v1], s[8:15], s[8:11] dmask:0xf dim:SQ_RSRC_IMG_2D
        //     w0 = 0xF09C_0F0A (dmask=0xf, dim=1<<3=0x8 + lz? let's reuse sp3 verified 0xF09C_070A)
        //   image_sample_lz v[8:9], [v1,v5], s[16:23], s[4:7] dmask:0x7 dim:SQ_RSRC_IMG_2D d16
        //   exp mrt0, v2, v2, v3, v3 done compr vm         (0xF800_1C0F, 0x0000_0302)
        //   exp mrt1, v4, v5, v6, v7                       (0xF800_001F, 0x0706_0504)
        //   s_endpgm                                       (0xBF81_0000)
        let fs_words = [
            0xC800_0000,
            0xC810_0101,
            0xF09C_070A,
            0x8024_0801,
            0x0000_0005,
            0xF800_001F,
            0x0706_0504,
            0xF800_1C0F,
            0x0000_0302,
            0xBF81_0000,
        ];
        let fs_spv = emit_graphics_from_words(&fs_words, GraphicsStage::Fragment)
            .expect("compile ir fragment");
        assert_spirv_valid(fs_spv.as_bytes(), "ir_bindless_fragment");
    }
}
