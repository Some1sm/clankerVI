//! Bridge between decoded GFX10 compute kernels / ray-tracing shaders and native SPIR-V 1.6.

use crate::ShaderError;
use crate::dxbc::{Container, FourCC};
use crate::gfx10::decode;
use crate::native::{HwStage, RootType, StageIo, native_programs};

use super::{
    VkbackComputeAbi, Vkd3dComputeAbi, emit_compute_from_words, emit_vkback_compute_from_words,
    emit_vkd3d_compute_from_words,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpirvCompileTarget {
    Compute { workgroup_size: [u32; 3] },
    GraphicsVertex,
    GraphicsFragment,
}

#[derive(Debug, Clone)]
pub struct CompiledSpirvProgram {
    pub words: Vec<u32>,
    pub push_constant_size: u32,
    pub hw_bvh64: bool,
    pub target: SpirvCompileTarget,
}

impl CompiledSpirvProgram {
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `words` is a contiguous `[u32]` slice with 4-byte alignment and no padding.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.words.len() * 4) }
    }
}

/// Returns true when the decoded GFX10 instruction stream contains a BVH intersection op.
pub fn uses_bvh_intersect(gfx10_words: &[u32]) -> Result<bool, ShaderError> {
    let mut bytes = Vec::with_capacity(gfx10_words.len() * 4);
    for &w in gfx10_words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let insts = decode(&bytes)?;
    Ok(insts.iter().any(|inst| {
        matches!(
            inst.name(),
            Some("image_bvh_intersect_ray" | "image_bvh64_intersect_ray")
        )
    }))
}

/// Compiles a GFX10 compute stream directly into SPIR-V 1.6, lowering `image_bvh*_intersect_ray`
/// inline to `OpExtInst "RADV.bvh64" 1` when `hw_bvh64` is enabled and BVH ops are present.
pub fn compile_compute_with_hw_bvh64(
    gfx10_words: &[u32],
    workgroup_size: [u32; 3],
    hw_bvh64: bool,
) -> Result<CompiledSpirvProgram, ShaderError> {
    let target = SpirvCompileTarget::Compute { workgroup_size };
    let has_bvh = hw_bvh64 && uses_bvh_intersect(gfx10_words)?;
    let spv = emit_compute_from_words(gfx10_words, workgroup_size)?;
    Ok(CompiledSpirvProgram {
        words: spv.words,
        push_constant_size: spv.push_constant_size,
        hw_bvh64: has_bvh,
        target,
    })
}

/// Attempts direct RDNA2/GFX10 -> SPIR-V 1.6 compilation from raw little-endian instruction
/// bytes for passthrough into patched `vkd3d-proton`, returning `None` on unsupported opcodes.
pub fn try_compile_direct_spirv_compute(
    gfx10_bytes: &[u8],
    workgroup_size: [u32; 3],
    hw_bvh64: bool,
) -> Option<Vec<u8>> {
    let words = decode_le_words(gfx10_bytes)?;
    let compiled = compile_compute_with_hw_bvh64(&words, workgroup_size, hw_bvh64).ok()?;
    Some(compiled.as_bytes().to_vec())
}

fn decode_le_words(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(4) {
        return None;
    }
    Some(
        bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

/// Returns true when the decoded GFX10 instruction stream contains any `global_*` or `flat_*`
/// memory instruction whose title virtual address would require `SLOT_MEMORY` directory lookup.
pub fn has_global_mem_ops(gfx10_bytes: &[u8]) -> bool {
    let Ok(insts) = decode(gfx10_bytes) else {
        return true;
    };
    insts.iter().any(|inst| {
        inst.name()
            .is_some_and(|n| n.starts_with("global_") || n.starts_with("flat_"))
    })
}

/// Output of direct RDNA 2 / GFX10 -> SPIR-V 1.6 compilation for `vkback`.
#[derive(Debug, Clone)]
pub struct DirectVkbackCompute {
    pub spirv_bytes: Vec<u8>,
    pub threads: [u32; 3],
    pub user_dwords: u32,
    /// Entries formatted for `vkback::shader::parse`: `[index, slot, root_code, dword]`.
    pub user_data: Vec<[u32; 4]>,
    pub wave64: bool,
}

/// Returns true when the decoded GFX10 instruction stream contains any `s_load_*` or scalar
/// memory instruction whose title virtual address would require `vkback` descriptor/table lookup.
fn has_smem_ops(gfx10_bytes: &[u8]) -> bool {
    let Ok(insts) = decode(gfx10_bytes) else {
        return true;
    };
    insts
        .iter()
        .any(|inst| matches!(inst.fields(false), crate::gfx10::Fields::Smem { .. }))
}

/// Attempts direct RDNA2/GFX10 -> SPIR-V 1.6 compilation from raw little-endian instruction
/// bytes using `vkback`'s 256-byte `PushConstant` block (`push_base` + root VAs + user data).
pub fn try_compile_direct_spirv_compute_vkback(
    gfx10_bytes: &[u8],
    abi: &VkbackComputeAbi,
) -> Option<Vec<u8>> {
    let words = decode_le_words(gfx10_bytes)?;
    let spv = emit_vkback_compute_from_words(&words, abi).ok()?;
    Some(spv.as_bytes().to_vec())
}

/// Attempts direct RDNA2/GFX10 -> SPIR-V 1.6 compilation directly from a console shader
/// container (`DXBC`) for `vkback`, bypassing DXIL emission and `dxil-spirv`. Returns `None`
/// whenever the shader is not a self-contained compute kernel using only root constants.
pub fn try_compile_direct_vkback_container(
    container: &[u8],
    push_base_dwords: u32,
) -> Option<DirectVkbackCompute> {
    let parsed = Container::parse(container).ok()?;
    let part = parsed
        .part(FourCC::DXIL)
        .or_else(|| parsed.part(FourCC::ACCC))?;
    let progs = native_programs(part.data).ok()?;
    if progs.len() != 1 {
        return None;
    }
    let prog = &progs[0];
    let StageIo::Cs(cs) = &prog.io else {
        return None;
    };
    if prog.stage != HwStage::Cs
        || !cs.threads.iter().all(|&n| n > 0)
        || crate::spill::is_spilled(prog)
        || !prog.used.is_empty()
        || !prog.layout.iter().all(|p| p.root == RootType::Constants)
        || (cs.rsrc2 & 1) != 0
    {
        return None;
    }
    let sys = cs.system_sgprs();
    if sys.1.is_some() {
        return None;
    }
    if prog.code.is_empty()
        || !prog.code.len().is_multiple_of(4)
        || has_global_mem_ops(&prog.code)
        || has_smem_ops(&prog.code)
    {
        return None;
    }

    let mut max_dword = 0u32;
    let mut sgpr_user_data = Vec::new();
    let mut user_data = Vec::new();
    for p in &prog.layout {
        for dw in 0..p.sgprs {
            let index = u32::from(p.user_data) + dw;
            let sgpr = prog.stage.user_sgpr(p.user_data).saturating_add(dw as u8);
            sgpr_user_data.push((sgpr, index));
            user_data.push([index, u32::from(p.slot), 0, dw]);
            max_dword = max_dword.max(index + 1);
        }
    }
    let user_dwords = max_dword.div_ceil(4) * 4;
    if push_base_dwords + user_dwords > 64 {
        return None;
    }

    let abi = VkbackComputeAbi {
        workgroup_size: cs.threads,
        push_base_dwords,
        raw_va_count: 0,
        user_data_dwords: user_dwords,
        sgpr_user_data,
        system_sgprs: sys,
        thread_id_vgprs: cs.thread_id_vgprs(),
    };
    let spirv_bytes = try_compile_direct_spirv_compute_vkback(&prog.code, &abi)?;
    Some(DirectVkbackCompute {
        spirv_bytes,
        threads: cs.threads,
        user_dwords,
        user_data,
        wave64: prog.wave64,
    })
}

/// Attempts direct RDNA2/GFX10 -> SPIR-V 1.6 compilation from raw little-endian instruction
/// bytes using `vkd3d-proton`'s `DescriptorSet = 102, Binding = 0` root-constant UBO layout.
pub fn try_compile_direct_spirv_compute_vkd3d(
    gfx10_bytes: &[u8],
    abi: &Vkd3dComputeAbi,
) -> Option<Vec<u8>> {
    let words = decode_le_words(gfx10_bytes)?;
    let spv = emit_vkd3d_compute_from_words(&words, abi).ok()?;
    Some(spv.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spirv::{sample_fma_gfx10_words, tests::validate_spirv_bytes};

    #[test]
    fn ir_bridge_compiles_compute_and_detects_bvh_ops() {
        let fma = sample_fma_gfx10_words();
        assert!(!uses_bvh_intersect(&fma).expect("decode fma"));
        let compiled =
            compile_compute_with_hw_bvh64(&fma, [64, 1, 1], true).expect("compile compute");
        assert!(!compiled.hw_bvh64);
        assert_eq!(
            compiled.target,
            SpirvCompileTarget::Compute {
                workgroup_size: [64, 1, 1]
            }
        );
        validate_spirv_bytes(compiled.as_bytes());
    }

    #[test]
    fn ir_bridge_emits_radv_bvh64_when_bvh_opcode_present() {
        // Real GFX10 MIMG `image_bvh64_intersect_ray v[13:16], [v1..v12], s[16:19]` + `s_endpgm`.
        let mimg_bvh64 = [
            0xF19C_9F07,
            0x0040_0D01,
            0x0504_0302,
            0x0908_0706,
            0x000C_0B0A,
            0xBF81_0000,
        ];
        assert!(uses_bvh_intersect(&mimg_bvh64).expect("decode mimg bvh64"));
        let compiled =
            compile_compute_with_hw_bvh64(&mimg_bvh64, [64, 1, 1], true).expect("compile hw bvh64");
        assert!(compiled.hw_bvh64);
        assert!(
            compiled.words.windows(2).any(|w| w == [0x5644_4152, 0x6876_622E]),
            "SPIR-V module should import RADV.bvh64"
        );
    }

    #[test]
    fn ir_bridge_vkd3d_set102_compute_validates_with_spirv_val() {
        let fma = sample_fma_gfx10_words();
        let bytes: Vec<u8> = fma.iter().flat_map(|w| w.to_le_bytes()).collect();
        let abi = Vkd3dComputeAbi {
            workgroup_size: [64, 1, 1],
            raw_va_count: 2,
            user_data_dwords: 4,
            sgpr_user_data: vec![(0, 0), (1, 1), (2, 2), (3, 3)],
            system_sgprs: ([Some(4), None, None], None),
            thread_id_vgprs: 1,
        };
        let spv_bytes =
            try_compile_direct_spirv_compute_vkd3d(&bytes, &abi).expect("vkd3d spirv compile");
        validate_spirv_bytes(&spv_bytes);
    }

    #[test]
    fn ir_bridge_vkback_push_constant_compute_validates_with_spirv_val() {
        let fma = sample_fma_gfx10_words();
        let bytes: Vec<u8> = fma.iter().flat_map(|w| w.to_le_bytes()).collect();
        let abi = VkbackComputeAbi {
            workgroup_size: [64, 1, 1],
            push_base_dwords: 0,
            raw_va_count: 2,
            user_data_dwords: 4,
            sgpr_user_data: vec![(0, 0), (1, 1), (2, 2), (3, 3)],
            system_sgprs: ([Some(4), None, None], None),
            thread_id_vgprs: 1,
        };
        let spv_bytes =
            try_compile_direct_spirv_compute_vkback(&bytes, &abi).expect("vkback spirv compile");
        validate_spirv_bytes(&spv_bytes);
    }
}
