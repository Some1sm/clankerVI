use std::sync::Arc;
use std::time::Instant;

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
    ComputePushConstants, RenderTarget, VkCommandEncoder, VkDeviceContext, VkPipelineCache,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 4],
    color: [f32; 4],
}

#[test]
fn direct_vk_10k_draws_benchmark() {
    let vs = emit_bda_vertex_shader();
    let fs = emit_passthrough_fragment_shader();

    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    let cache = Arc::new(VkPipelineCache::new(Arc::clone(&ctx)));
    let pipeline = cache
        .get_or_create_graphics(
            0xDEAD_BEEF,
            &vs.words,
            &fs.words,
            VK_FORMAT_R8G8B8A8_UNORM,
            vs.push_constant_size,
        )
        .expect("cached graphics pipeline");
    assert_eq!(cache.counts(), (0, 1));

    const W: u32 = 64;
    const H: u32 = 64;
    const THREADS: usize = 4;
    const DRAWS_PER_THREAD: usize = 2500;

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
    let vb_addr = vb.device_address;

    let targets: Vec<Arc<RenderTarget>> = (0..THREADS)
        .map(|_| Arc::new(RenderTarget::new_rgba8(Arc::clone(&ctx), W, H).expect("target")))
        .collect();
    let mut readbacks: Vec<_> = (0..THREADS)
        .map(|_| ctx.alloc_host_bda_buffer((W * H * 4) as u64).expect("readback"))
        .collect();

    let record_start = Instant::now();
    let mut handles = Vec::with_capacity(THREADS);
    for t in 0..THREADS {
        let ctx_t = Arc::clone(&ctx);
        let gp_t = Arc::clone(&pipeline);
        let rt_t = Arc::clone(&targets[t]);
        let rb_buf = readbacks[t].buffer;
        handles.push(std::thread::spawn(move || {
            let mut enc = VkCommandEncoder::new(ctx_t).expect("encoder");
            let cmd = enc.begin().expect("begin");
            rt_t.cmd_transition(
                cmd,
                VK_IMAGE_LAYOUT_UNDEFINED,
                VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                VK_PIPELINE_STAGE_2_TOP_OF_PIPE_BIT,
                0,
                VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
                VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
            );
            enc.begin_rendering(&rt_t, [0.0, 0.0, 1.0, 1.0])
                .expect("begin_rendering");
            let pc = ComputePushConstants {
                arg0: vb_addr,
                ..Default::default()
            };
            for _ in 0..DRAWS_PER_THREAD {
                enc.draw_bda(&gp_t, &pc, 3, W, H).expect("draw_bda");
            }
            enc.end_rendering(&rt_t).expect("end_rendering");
            rt_t.cmd_transition(
                cmd,
                VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
                VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT,
                VK_PIPELINE_STAGE_2_TRANSFER_BIT,
                VK_ACCESS_2_TRANSFER_READ_BIT,
            );
            // SAFETY: caller ensures buffer stays alive across submit.
            let _ = rb_buf;
            let draws = enc.draw_calls;
            let cmd = enc.finish().expect("finish");
            (enc, cmd as usize, draws)
        }));
    }

    let mut encoders = Vec::with_capacity(THREADS);
    let mut cmds = Vec::with_capacity(THREADS);
    let mut total_draws = 0u64;
    for h in handles {
        let (enc, cmd_addr, draws) = h.join().expect("join");
        cmds.push(cmd_addr as *mut std::ffi::c_void);
        encoders.push(enc);
        total_draws += draws;
    }
    let record_ms = record_start.elapsed().as_secs_f64() * 1000.0;

    let tv = ctx.submit_batch(&cmds).expect("submit 10k draws");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait 10k draws");
    let total_ms = record_start.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(total_draws, (THREADS * DRAWS_PER_THREAD) as u64);
    eprintln!(
        "Direct Vulkan 1.4 ({}): recorded {} draws across {} threads in {:.2} ms (total submit+GPU wait {:.2} ms)",
        ctx.device_name, total_draws, THREADS, record_ms, total_ms
    );
    assert!(
        record_ms < 50.0,
        "10k parallel direct Vulkan draws took too long to record: {record_ms:.2} ms"
    );

    // Copy target 0 to readback buffer 0 and verify rendered pixels.
    let mut copy_enc = VkCommandEncoder::new(Arc::clone(&ctx)).expect("copy enc");
    let copy_cmd = copy_enc.begin().expect("copy begin");
    targets[0].cmd_copy_to_buffer(copy_cmd, &readbacks[0]);
    let copy_cmd = copy_enc.finish().expect("copy finish");
    let copy_tv = ctx.submit_one(copy_cmd).expect("submit copy");
    ctx.wait_timeline(copy_tv, 5_000_000_000)
        .expect("wait copy");

    let pixels: Vec<u8> = readbacks[0].read_slice((W * H * 4) as usize).expect("readback");
    let center = ((32 * W + 32) * 4) as usize;
    assert_eq!(&pixels[0..4], &[0, 0, 255, 255]);
    assert_eq!(&pixels[center..center + 4], &[0, 255, 0, 255]);
    drop(encoders);
    drop(readbacks.pop());
}
