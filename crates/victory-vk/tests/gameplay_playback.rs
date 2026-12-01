use std::sync::Arc;

use victory_shader::spirv::{
    GraphicsStage, emit_bindless_textured_fragment_shader, emit_graphics_from_words,
    emit_indirect_clamp_compute,
};
use victory_vk::ffi::{
    VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_2_TRANSFER_READ_BIT, VK_CULL_MODE_NONE,
    VK_FORMAT_D32_SFLOAT, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_2_TRANSFER_BIT,
};
use victory_vk::{
    BindlessHeap, ComputePushConstants, DepthTarget, GraphicsPipelineDesc, RenderTarget,
    SampledTexture, VkCmd, VkCommandPlayer, VkDeviceContext, VkPipelineCache, VkResourceRegistry,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct TexturedVertex {
    pos: [f32; 4],
    uv_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DrawIndirectArgs {
    vertex_count: u32,
    instance_count: u32,
    first_vertex: u32,
    first_instance: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ClampLimits {
    max_0: u32,
    max_1: u32,
    max_2: u32,
    max_3: u32,
}

fn vop2(op: u32, vdst: u32, src0: u32, vsrc1: u32) -> u32 {
    (op << 25) | (vdst << 17) | (vsrc1 << 9) | src0
}

fn global(op: u32, vdst: u32, saddr: u32, data: u32, vaddr: u32, glc: bool) -> [u32; 2] {
    [
        (0x37u32 << 26) | (op << 18) | (u32::from(glc) << 16) | (2u32 << 14),
        (vdst << 24) | (saddr << 16) | (data << 8) | vaddr,
    ]
}

/// Real GFX10/RDNA2 Vertex Shader decoded through `ir::build` -> `structure::structure` -> SPIR-V 1.6:
///   v1 = v0 << 5                  (gl_VertexIndex * 32)
///   v[4:7]  = global_load_dwordx4(s[0:1] + v1)          (pos)
///   v2 = v1 + 16
///   v[8:11] = global_load_dwordx4(s[0:1] + v2)          (uv_color)
///   exp pos0, v4, v5, v6, v7 done
///   exp param0, v8, v9, v10, v11
///   s_endpgm
fn structured_ir_rdna2_vertex_words() -> Vec<u32> {
    let mut w = Vec::new();
    w.push(vop2(0x1a, 1, 133, 0)); // v_lshlrev_b32 v1, 5, v0
    w.extend(global(0x0e, 4, 0, 0, 1, false)); // global_load_dwordx4 v[4:7], v1, s[0:1]
    w.push(vop2(0x25, 2, 144, 1)); // v_add_nc_u32 v2, 16, v1
    w.extend(global(0x0e, 8, 0, 0, 2, false)); // global_load_dwordx4 v[8:11], v2, s[0:1]
    w.extend([0xF800_08CF, 0x0706_0504]); // exp pos0, v4, v5, v6, v7 done
    w.extend([0xF800_020F, 0x0B0A_0908]); // exp param0, v8, v9, v10, v11
    w.push(0xBF81_0000); // s_endpgm
    w
}

#[test]
fn structured_ir_graphics_bindless_mrt_depth_and_indirect_clamp_on_radv() {
    let ctx = VkDeviceContext::new_with_wsi().expect("init Vulkan 1.4 with WSI fallback");
    eprintln!(
        "Running full victory-vk gameplay playback on GPU: {}",
        ctx.device_name
    );

    let heap = Arc::new(BindlessHeap::new(Arc::clone(&ctx), 64, 16).expect("bindless heap"));
    let sampler = heap.create_linear_sampler().expect("sampler");
    heap.update_sampler(0, sampler);

    let registry = VkResourceRegistry::new();

    // Compile Structured-IR RDNA2 Vertex Shader + Bindless 2-MRT Fragment Shader -> SPIR-V 1.6.
    let vs_words = structured_ir_rdna2_vertex_words();
    let vs = emit_graphics_from_words(&vs_words, GraphicsStage::Vertex)
        .expect("Structured-IR RDNA2 vertex shader -> SPIR-V 1.6");
    let fs = emit_bindless_textured_fragment_shader(2);
    let clamp_spv = emit_indirect_clamp_compute([64, 1, 1]);

    let pipelines = VkPipelineCache::new(Arc::clone(&ctx));
    let color_formats = [VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM];
    let layouts = [heap.layout];
    let gfx_pipe = pipelines
        .get_or_create_graphics_desc(
            0x4750_0001,
            &vs.words,
            &fs.words,
            &GraphicsPipelineDesc {
                color_formats: &color_formats,
                depth_format: Some(VK_FORMAT_D32_SFLOAT),
                descriptor_set_layouts: &layouts,
                depth_test: true,
                depth_write: true,
                cull_mode: VK_CULL_MODE_NONE,
                blend_enable: false,
                push_constant_size: 40,
            },
        )
        .expect("create MRT+depth+bindless graphics pipeline");
    let clamp_pipe = pipelines
        .get_or_create_compute(0x434C_4D50, &clamp_spv.words, clamp_spv.push_constant_size)
        .expect("create indirect clamp compute pipeline");

    // Upload two distinct 2x2 RGBA8 textures into BindlessHeap slots 0 and 1.
    const TEX0_RGBA: [u8; 4] = [200, 80, 40, 255];
    const TEX1_RGBA: [u8; 4] = [40, 160, 220, 255];

    let mut stg0 = ctx.alloc_host_bda_buffer(16).expect("stg0");
    stg0.write_slice(&[TEX0_RGBA; 4]).expect("write stg0");
    let stg0 = Arc::new(stg0);
    let tex0 = Arc::new(SampledTexture::new_rgba8(Arc::clone(&ctx), 2, 2).expect("tex0"));
    heap.update_sampled_image(0, tex0.view);
    registry.register_texture(0x8000_1000, Arc::clone(&tex0), 0);

    let mut stg1 = ctx.alloc_host_bda_buffer(16).expect("stg1");
    stg1.write_slice(&[TEX1_RGBA; 4]).expect("write stg1");
    let stg1 = Arc::new(stg1);
    let tex1 = Arc::new(SampledTexture::new_rgba8(Arc::clone(&ctx), 2, 2).expect("tex1"));
    heap.update_sampled_image(1, tex1.view);
    registry.register_texture(0x8000_2000, Arc::clone(&tex1), 1);

    // Near fullscreen quad (z = 0.25 -> should win depth test against far quad at z = 0.75).
    let quad_near = [
        TexturedVertex { pos: [-1.0, -1.0, 0.25, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [ 1.0, -1.0, 0.25, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [ 1.0,  1.0, 0.25, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [-1.0, -1.0, 0.25, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [ 1.0,  1.0, 0.25, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [-1.0,  1.0, 0.25, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
    ];
    let quad_far = [
        TexturedVertex { pos: [-1.0, -1.0, 0.75, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [ 1.0, -1.0, 0.75, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [ 1.0,  1.0, 0.75, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [-1.0, -1.0, 0.75, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [ 1.0,  1.0, 0.75, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
        TexturedVertex { pos: [-1.0,  1.0, 0.75, 1.0], uv_color: [0.5, 0.5, 0.0, 1.0] },
    ];
    let mut vb_near = ctx
        .alloc_host_bda_buffer(std::mem::size_of_val(&quad_near) as u64)
        .expect("vb_near");
    vb_near.write_slice(&quad_near).expect("write vb_near");
    let vb_near = Arc::new(vb_near);

    let mut vb_far = ctx
        .alloc_host_bda_buffer(std::mem::size_of_val(&quad_far) as u64)
        .expect("vb_far");
    vb_far.write_slice(&quad_far).expect("write vb_far");
    let vb_far = Arc::new(vb_far);

    // Deliberately corrupted out-of-bounds indirect draw args (`vertex_count = 9999`), clamped by SPIR-V compute to 6!
    let mut ind_buf = victory_vk::BdaBuffer::new_host_visible_with_usage(
        Arc::clone(&ctx),
        16,
        victory_vk::ffi::VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT,
    )
    .expect("indirect buf");
    ind_buf
        .write_slice(&[DrawIndirectArgs {
            vertex_count: 9999,
            instance_count: 50,
            first_vertex: 3,
            first_instance: 2,
        }])
        .expect("write indirect args");
    let ind_buf = Arc::new(ind_buf);

    let mut lim_buf = ctx.alloc_host_bda_buffer(16).expect("limits buf");
    lim_buf
        .write_slice(&[ClampLimits {
            max_0: 6,
            max_1: 1,
            max_2: 0,
            max_3: 0,
        }])
        .expect("write limits");
    let lim_buf = Arc::new(lim_buf);

    const W: u32 = 32;
    const H: u32 = 32;
    let mrt0 = Arc::new(RenderTarget::new_rgba8(Arc::clone(&ctx), W, H).expect("mrt0"));
    let mrt1 = Arc::new(RenderTarget::new_rgba8(Arc::clone(&ctx), W, H).expect("mrt1"));
    let depth = Arc::new(DepthTarget::new_d32f(Arc::clone(&ctx), W, H).expect("depth"));
    registry.register_render_target(0x9000_0000, Arc::clone(&mrt0));
    registry.register_render_target(0x9000_1000, Arc::clone(&mrt1));
    registry.register_depth_target(0x9000_2000, Arc::clone(&depth));
    assert_eq!(registry.counts(), (0, 2, 2, 1));

    let read0 = Arc::new(ctx.alloc_host_bda_buffer((W * H * 4) as u64).expect("read0"));
    let read1 = Arc::new(ctx.alloc_host_bda_buffer((W * H * 4) as u64).expect("read1"));

    let cmds = vec![
        VkCmd::UploadTexture {
            texture: Arc::clone(&tex0),
            staging: Arc::clone(&stg0),
        },
        VkCmd::UploadTexture {
            texture: Arc::clone(&tex1),
            staging: Arc::clone(&stg1),
        },
        VkCmd::ClampIndirect {
            clamp_pipeline: clamp_pipe,
            args_bda: ind_buf.device_address,
            limits_bda: lim_buf.device_address,
            job_count: 1,
        },
        VkCmd::ComputeToIndirectBarrier,
        VkCmd::BeginRenderingMrt {
            width: W,
            height: H,
            color_attachments: vec![
                (Arc::clone(&mrt0), [0.0, 0.0, 0.0, 1.0]),
                (Arc::clone(&mrt1), [0.0, 0.0, 0.0, 1.0]),
            ],
            depth: Some((Arc::clone(&depth), 1.0)),
        },
        VkCmd::BindBindless {
            pipeline: Arc::clone(&gfx_pipe),
        },
        // Draw 1 (near z=0.25 via clamped indirect draw, bindless slot 0 = orange-red)
        VkCmd::DrawIndirect {
            pipeline: Arc::clone(&gfx_pipe),
            pc: ComputePushConstants {
                arg0: vb_near.device_address,
                count: 0, // texture slot 0
                _pad: 0,  // sampler slot 0
                ..Default::default()
            },
            indirect_buf: Arc::clone(&ind_buf),
            offset: 0,
            draw_count: 1,
            stride: 16,
            width: W,
            height: H,
        },
        // Draw 2 (far z=0.75, bindless slot 1 = blue -> MUST be occluded by depth test)
        VkCmd::DrawBda {
            pipeline: Arc::clone(&gfx_pipe),
            pc: ComputePushConstants {
                arg0: vb_far.device_address,
                count: 1, // texture slot 1
                _pad: 0,  // sampler slot 0
                ..Default::default()
            },
            vertex_count: 6,
            width: W,
            height: H,
        },
        VkCmd::EndRendering,
        VkCmd::TransitionRenderTarget {
            target: Arc::clone(&mrt0),
            old_layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            new_layout: VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            src_stage: VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
            src_access: VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
            dst_stage: VK_PIPELINE_STAGE_2_TRANSFER_BIT,
            dst_access: VK_ACCESS_2_TRANSFER_READ_BIT,
        },
        VkCmd::TransitionRenderTarget {
            target: Arc::clone(&mrt1),
            old_layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            new_layout: VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            src_stage: VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
            src_access: VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
            dst_stage: VK_PIPELINE_STAGE_2_TRANSFER_BIT,
            dst_access: VK_ACCESS_2_TRANSFER_READ_BIT,
        },
        VkCmd::CopyRenderTargetToBuffer {
            target: Arc::clone(&mrt0),
            dst: Arc::clone(&read0),
        },
        VkCmd::CopyRenderTargetToBuffer {
            target: Arc::clone(&mrt1),
            dst: Arc::clone(&read1),
        },
    ];

    let mut player = VkCommandPlayer::new(Arc::clone(&ctx), Arc::clone(&heap)).expect("player");
    let stats = player.execute(&cmds).expect("execute full gameplay stream");
    assert_eq!(stats.draws, 2);
    assert_eq!(stats.dispatches, 1);
    assert_eq!(stats.indirect_clamps, 1);
    assert_eq!(stats.passes, 1);

    // Verify indirect clamp actually mutated the buffer on GPU.
    let clamped: Vec<DrawIndirectArgs> = ind_buf.read_slice(1).expect("read indirect");
    assert_eq!(clamped[0].vertex_count, 6);
    assert_eq!(clamped[0].instance_count, 1);
    assert_eq!(clamped[0].first_vertex, 0);
    assert_eq!(clamped[0].first_instance, 0);

    let px0: Vec<[u8; 4]> = read0.read_slice((W * H) as usize).expect("read mrt0");
    let px1: Vec<[u8; 4]> = read1.read_slice((W * H) as usize).expect("read mrt1");
    let center = (H as usize / 2) * W as usize + (W as usize / 2);

    // Center pixel in MRT0 must match TEX0 ([200, 80, 40, 255]), NOT occluded TEX1 ([40, 160, 220, 255]).
    let c0 = px0[center];
    let c1 = px1[center];
    eprintln!(
        "gameplay_playback center pixel: MRT0={c0:?}, MRT1={c1:?}, stats={stats:?}"
    );
    assert!(
        c0[0].abs_diff(TEX0_RGBA[0]) <= 2
            && c0[1].abs_diff(TEX0_RGBA[1]) <= 2
            && c0[2].abs_diff(TEX0_RGBA[2]) <= 2
            && c0[3] == 255,
        "MRT0 mismatch: got {c0:?}, expected ~{TEX0_RGBA:?}"
    );
    // MRT1 writes (b, 0.5*g, r, 1.0) => [40, 40, 200, 255].
    assert!(
        c1[0].abs_diff(40) <= 2
            && c1[1].abs_diff(40) <= 2
            && c1[2].abs_diff(200) <= 2
            && c1[3] == 255,
        "MRT1 mismatch: got {c1:?}, expected ~[40, 40, 200, 255]"
    );

    heap.destroy_sampler(sampler);
}
