//! SPIR-V 1.6 graphics shader emitters (Vertex BDA fetch & Fragment passthrough).

use super::builder::{
    ADDR_LOGICAL, ADDR_PHYSICAL_STORAGE_BUFFER64, BUILTIN_POSITION, BUILTIN_VERTEX_INDEX, BinOp,
    CAP_INT64, CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES, CAP_SHADER, DEC_BLOCK, DEC_BUILTIN,
    DEC_LOCATION, DEC_OFFSET, EXEC_MODEL_FRAGMENT, EXEC_MODEL_VERTEX, MEM_GLSL450, ModuleBuilder,
    STORAGE_INPUT, STORAGE_OUTPUT, STORAGE_PHYSICAL_STORAGE_BUFFER, STORAGE_PUSH_CONSTANT,
};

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

    let ty_pc_struct = b.type_struct(&[ty_u64, ty_u64, ty_u64, ty_u64, ty_u32, ty_u32]);
    b.decorate(ty_pc_struct, DEC_BLOCK, &[]);
    b.member_decorate(ty_pc_struct, 0, DEC_OFFSET, &[0]);
    b.member_decorate(ty_pc_struct, 1, DEC_OFFSET, &[8]);
    b.member_decorate(ty_pc_struct, 2, DEC_OFFSET, &[16]);
    b.member_decorate(ty_pc_struct, 3, DEC_OFFSET, &[24]);
    b.member_decorate(ty_pc_struct, 4, DEC_OFFSET, &[32]);
    b.member_decorate(ty_pc_struct, 5, DEC_OFFSET, &[36]);

    let ty_ptr_in_u32 = b.type_pointer(STORAGE_INPUT, ty_u32);
    let ty_ptr_out_v4f32 = b.type_pointer(STORAGE_OUTPUT, ty_v4f32);
    let ty_ptr_pc_struct = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_pc_struct);
    let ty_ptr_pc_u64 = b.type_pointer(STORAGE_PUSH_CONSTANT, ty_u64);
    let ty_ptr_psb_f32 = b.type_pointer(STORAGE_PHYSICAL_STORAGE_BUFFER, ty_f32);

    let var_vid = b.global_variable(ty_ptr_in_u32, STORAGE_INPUT);
    b.decorate(var_vid, DEC_BUILTIN, &[BUILTIN_VERTEX_INDEX]);

    let var_pc = b.global_variable(ty_ptr_pc_struct, STORAGE_PUSH_CONSTANT);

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
    }
}
