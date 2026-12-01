use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;

use victory_shader::spirv::graphics::{
    emit_bda_vertex_shader, emit_passthrough_fragment_shader,
};
use victory_vk::ffi::{
    VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_2_TRANSFER_READ_BIT,
    VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED,
    VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
    VK_PIPELINE_STAGE_2_TRANSFER_BIT,
};
use victory_vk::{
    BindlessHeap, ComputePushConstants, GraphicsPipeline, RenderTarget, ThreadCommandPool,
    VkDeviceContext,
};

fn validate_spirv_1_6(bytes: &[u8]) {
    let mut child = Command::new("spirv-val")
        .args(["--target-env", "vulkan1.4", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spirv-val must be available in nix-shell");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(bytes)
        .expect("write spirv");
    let out = child.wait_with_output().expect("wait spirv-val");
    assert!(
        out.status.success(),
        "spirv-val failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 4],
    color: [f32; 4],
}

#[test]
fn dynamic_rendering_triangle_on_radv() {
    let vs = emit_bda_vertex_shader();
    let fs = emit_passthrough_fragment_shader();
    validate_spirv_1_6(vs.as_bytes());
    validate_spirv_1_6(fs.as_bytes());

    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    eprintln!(
        "Running Vulkan 1.4 dynamicRendering triangle on: {}",
        ctx.device_name
    );

    const W: u32 = 64;
    const H: u32 = 64;
    let target = RenderTarget::new_rgba8(Arc::clone(&ctx), W, H).expect("create render target");
    let mut readback = ctx
        .alloc_host_bda_buffer((W * H * 4) as u64)
        .expect("alloc readback buffer");
    readback
        .write_slice(&vec![0u8; (W * H * 4) as usize])
        .expect("zero readback");

    // Centered green triangle around (0, 0) in NDC, leaving corner (0, 0) uncovered (blue clear).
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
        .expect("alloc BDA vertex buffer");
    vb.write_slice(&verts).expect("upload vertices");

    let gp = GraphicsPipeline::from_spirv_dynamic(
        Arc::clone(&ctx),
        &vs.words,
        &fs.words,
        VK_FORMAT_R8G8B8A8_UNORM,
        vs.push_constant_size,
    )
    .expect("create graphics pipeline");

    let mut pool = ThreadCommandPool::new(Arc::clone(&ctx)).expect("cmd pool");
    let cmd = pool.begin_primary().expect("begin cmd");

    target.cmd_transition(
        cmd,
        VK_IMAGE_LAYOUT_UNDEFINED,
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
        0,
        VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
    );
    target.cmd_begin_rendering(cmd, [0.0, 0.0, 1.0, 1.0]);
    let pc = ComputePushConstants {
        arg0: vb.device_address,
        ..Default::default()
    };
    gp.cmd_bind_and_draw(cmd, &pc, 3, W, H);
    target.cmd_end_rendering(cmd);

    target.cmd_transition(
        cmd,
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
        VK_PIPELINE_STAGE_2_TRANSFER_BIT,
        VK_ACCESS_2_TRANSFER_READ_BIT,
    );
    target.cmd_copy_to_buffer(cmd, &readback);
    pool.end(cmd).expect("end cmd");

    let tv = ctx.submit_one(cmd).expect("submit draw");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait draw");

    let pixels: Vec<u8> = readback.read_slice((W * H * 4) as usize).expect("readback");
    let px = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * W + x) * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };

    assert_eq!(
        px(0, 0),
        [0, 0, 255, 255],
        "corner pixel should keep blue clear color"
    );
    assert_eq!(
        px(32, 32),
        [0, 255, 0, 255],
        "center pixel should be shaded green by BDA vertex + fragment pipeline"
    );
}

#[test]
fn bindless_descriptor_heap_on_radv() {
    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    let heap = BindlessHeap::new(Arc::clone(&ctx), 4096, 256).expect("create bindless heap");
    let rt = RenderTarget::new_rgba8(Arc::clone(&ctx), 32, 32).expect("create texture target");
    let sampler = heap.create_linear_sampler().expect("create linear sampler");
    heap.update_sampled_image(0, rt.view);
    heap.update_sampler(0, sampler);
    heap.destroy_sampler(sampler);
}
