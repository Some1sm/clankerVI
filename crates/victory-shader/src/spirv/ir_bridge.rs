//! Bridge between decoded GFX10 compute kernels / ray-tracing shaders and native SPIR-V 1.6.

use crate::ShaderError;
use crate::gfx10::decode;

use super::{Vkd3dComputeAbi, emit_compute_from_words, emit_vkd3d_compute_from_words};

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
    if gfx10_bytes.len() < 4 || gfx10_bytes.len() % 4 != 0 {
        return None;
    }
    let words: Vec<u32> = gfx10_bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let compiled = compile_compute_with_hw_bvh64(&words, workgroup_size, hw_bvh64).ok()?;
    Some(compiled.as_bytes().to_vec())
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

/// Attempts direct RDNA2/GFX10 -> SPIR-V 1.6 compilation from raw little-endian instruction
/// bytes using `vkd3d-proton`'s `DescriptorSet = 102, Binding = 0` root-constant UBO layout.
pub fn try_compile_direct_spirv_compute_vkd3d(
    gfx10_bytes: &[u8],
    abi: &Vkd3dComputeAbi,
) -> Option<Vec<u8>> {
    if gfx10_bytes.len() < 4 || gfx10_bytes.len() % 4 != 0 {
        return None;
    }
    let words: Vec<u32> = gfx10_bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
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
}
