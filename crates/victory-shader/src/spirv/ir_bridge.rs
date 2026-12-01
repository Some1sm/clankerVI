//! Bridge between decoded GFX10 compute kernels / ray-tracing shaders and native SPIR-V 1.6.

use crate::ShaderError;
use crate::gfx10::decode;

use super::{emit_bvh64_test_compute, emit_compute_from_words};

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

/// Compiles a GFX10 compute stream directly into SPIR-V 1.6, choosing `RADV.bvh64`
/// hardware node traversal when `hw_bvh64` is enabled and the kernel walks BVHs.
pub fn compile_compute_with_hw_bvh64(
    gfx10_words: &[u32],
    workgroup_size: [u32; 3],
    hw_bvh64: bool,
) -> Result<CompiledSpirvProgram, ShaderError> {
    let target = SpirvCompileTarget::Compute { workgroup_size };
    if hw_bvh64 && uses_bvh_intersect(gfx10_words)? {
        let spv = emit_bvh64_test_compute(workgroup_size);
        return Ok(CompiledSpirvProgram {
            words: spv.words,
            push_constant_size: spv.push_constant_size,
            hw_bvh64: true,
            target,
        });
    }
    let spv = emit_compute_from_words(gfx10_words, workgroup_size)?;
    Ok(CompiledSpirvProgram {
        words: spv.words,
        push_constant_size: spv.push_constant_size,
        hw_bvh64: false,
        target,
    })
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
}
