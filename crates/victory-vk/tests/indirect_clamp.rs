use std::sync::Arc;

use victory_shader::spirv::graphics::{
    emit_bda_vertex_shader, emit_passthrough_fragment_shader,
};
use victory_shader::spirv::{
    emit_compute_from_words, emit_indirect_clamp_compute, sample_fma_gfx10_words,
};
use victory_vk::ffi::{
    VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_2_TRANSFER_READ_BIT,
    VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT, VK_FORMAT_R8G8B8A8_UNORM,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    VK_IMAGE_LAYOUT_UNDEFINED, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_2_TRANSFER_BIT,
    VkDispatchIndirectCommand, VkDrawIndirectCommand,
};
use victory_vk::{
    BdaBuffer, ComputePushConstants, RenderTarget, VkCommandEncoder, VkDeviceContext,
    VkPipelineCache,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 4],
    color: [f32; 4],
}

#[test]
fn indirect_clamp_and_execute_on_radv() {
    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    let cache = VkPipelineCache::new(Arc::clone(&ctx));

    let clamp_spv = emit_indirect_clamp_compute([64, 1, 1]);
    let clamp_pipe = cache
        .get_or_create_compute(1, &clamp_spv.words, clamp_spv.push_constant_size)
        .expect("create clamp pipeline");

    let fma_words = sample_fma_gfx10_words();
    let fma_spv = emit_compute_from_words(&fma_words, [64, 1, 1]).expect("emit fma spirv");
    let fma_pipe = cache
        .get_or_create_compute(2, &fma_spv.words, fma_spv.push_constant_size)
        .expect("create fma pipeline");

    let vs = emit_bda_vertex_shader();
    let fs = emit_passthrough_fragment_shader();
    let gfx_pipe = cache
        .get_or_create_graphics(
            3,
            &vs.words,
            &fs.words,
            VK_FORMAT_R8G8B8A8_UNORM,
            vs.push_constant_size,
        )
        .expect("create graphics pipeline");

    // 2 indirect records (16 bytes each = 32 bytes):
    //   slot 0: VkDrawIndirectCommand (oversized vertexCount=999_999, instanceCount=500 -> clamped to 3, 1, 0, 0)
    //   slot 1: VkDispatchIndirectCommand padded to 4 dwords (999_999, 99, 99, 0 -> clamped to 4, 1, 1, 0)
    let mut args_buf = BdaBuffer::new_host_visible_with_usage(
        Arc::clone(&ctx),
        32,
        VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT,
    )
    .expect("alloc indirect args buffer");
    let initial_words: [u32; 8] = [
        999_999, 500, 7, 9, // oversized draw indirect
        999_999, 99, 99, 0, // oversized dispatch indirect
    ];
    args_buf.write_slice(&initial_words).expect("write args");

    let mut limits_buf = ctx.alloc_host_bda_buffer(32).expect("alloc limits buffer");
    let limit_words: [u32; 8] = [
        3, 1, 0, 0, // max draw: 1 triangle of 3 verts, 1 instance
        4, 1, 1, 0, // max dispatch: 4 workgroups (256 threads)
    ];
    limits_buf.write_slice(&limit_words).expect("write limits");

    // Vertex buffer for the single green triangle + target readback
    const W: u32 = 64;
    const H: u32 = 64;
    let target = RenderTarget::new_rgba8(Arc::clone(&ctx), W, H).expect("render target");
    let mut img_readback = ctx
        .alloc_host_bda_buffer((W * H * 4) as u64)
        .expect("alloc image readback");
    img_readback
        .write_slice(&vec![0u8; (W * H * 4) as usize])
        .expect("zero image readback");

    let verts = [
        Vertex {
            pos: [0.0, -0.5, 0.0, 1.0],
            color: [0.0, 1.0, 0.0, 1.0],
        },
        Vertex {
            pos: [0.5, 0.5, 0.0, 1.0],
            color: [0.0, 1.0, 0.0, 1.0],
        },
        Vertex {
            pos: [-0.5, 0.5, 0.0, 1.0],
            color: [0.0, 1.0, 0.0, 1.0],
        },
    ];
    let mut vb = ctx
        .alloc_host_bda_buffer(std::mem::size_of_val(&verts) as u64)
        .expect("alloc vb");
    vb.write_slice(&verts).expect("write vb");

    // Compute buffers for dispatch_indirect (4 * 64 = 256 f32 elements)
    const N: usize = 256;
    let mut cs_in = ctx
        .alloc_host_bda_buffer((N * 4) as u64)
        .expect("alloc cs_in");
    let mut cs_out = ctx
        .alloc_host_bda_buffer((N * 4) as u64)
        .expect("alloc cs_out");
    let in_vals: Vec<f32> = (0..N).map(|i| i as f32).collect();
    cs_in.write_slice(&in_vals).expect("write cs_in");
    cs_out.write_slice(&vec![0.0f32; N]).expect("zero cs_out");

    let mut enc = VkCommandEncoder::new(Arc::clone(&ctx)).expect("create encoder");
    let cmd = enc.begin().expect("begin cmd");

    let clamp_pc = ComputePushConstants {
        arg0: args_buf.device_address,
        arg1: limits_buf.device_address,
        count: 2,
        ..Default::default()
    };
    enc.dispatch_bda(&clamp_pipe, &clamp_pc, [1, 1, 1])
        .expect("dispatch clamp");
    enc.compute_to_indirect_barrier()
        .expect("compute->indirect barrier");

    let fma_pc = ComputePushConstants {
        arg0: cs_in.device_address,
        arg1: cs_out.device_address,
        count: N as u32,
        ..Default::default()
    };
    enc.dispatch_indirect(&fma_pipe, &fma_pc, &args_buf, 16)
        .expect("dispatch indirect");

    target.cmd_transition(
        cmd,
        VK_IMAGE_LAYOUT_UNDEFINED,
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
        0,
        VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
    );
    enc.begin_rendering(&target, [0.0, 0.0, 1.0, 1.0])
        .expect("begin rendering");
    let draw_pc = ComputePushConstants {
        arg0: vb.device_address,
        ..Default::default()
    };
    enc.draw_indirect(
        &gfx_pipe,
        &draw_pc,
        &args_buf,
        0,
        1,
        std::mem::size_of::<VkDrawIndirectCommand>() as u32,
        W,
        H,
    )
    .expect("draw indirect");
    enc.end_rendering(&target).expect("end rendering");

    target.cmd_transition(
        cmd,
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
        VK_PIPELINE_STAGE_2_TRANSFER_BIT,
        VK_ACCESS_2_TRANSFER_READ_BIT,
    );
    target.cmd_copy_to_buffer(cmd, &img_readback);

    let finished = enc.finish().expect("finish cmd");
    let tv = ctx.submit_one(finished).expect("submit");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait");

    let clamped: Vec<u32> = args_buf.read_slice(8).expect("read clamped args");
    assert_eq!(
        VkDrawIndirectCommand {
            vertexCount: clamped[0],
            instanceCount: clamped[1],
            firstVertex: clamped[2],
            firstInstance: clamped[3],
        },
        VkDrawIndirectCommand {
            vertexCount: 3,
            instanceCount: 1,
            firstVertex: 0,
            firstInstance: 0,
        }
    );
    assert_eq!(
        VkDispatchIndirectCommand {
            x: clamped[4],
            y: clamped[5],
            z: clamped[6],
        },
        VkDispatchIndirectCommand { x: 4, y: 1, z: 1 }
    );

    let pixels: Vec<u8> = img_readback.read_slice((W * H * 4) as usize).expect("pixels");
    let px = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * W + x) * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    assert_eq!(px(0, 0), [0, 0, 255, 255], "corner should stay blue");
    assert_eq!(px(32, 32), [0, 255, 0, 255], "center should be green triangle");

    let got_fma: Vec<f32> = cs_out.read_slice(N).expect("read cs_out");
    for (i, &val) in got_fma.iter().enumerate() {
        let expected = (i as f32) * 2.0 + 1.0;
        assert!(
            (val - expected).abs() < 1e-4,
            "cs_out[{i}] = {val}, expected {expected}"
        );
    }
    eprintln!(
        "indirect_clamp_and_execute_on_radv passed on {} (clamped={clamped:?})",
        ctx.device_name
    );
}
