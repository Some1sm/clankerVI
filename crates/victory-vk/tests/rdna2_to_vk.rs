use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;

use victory_shader::spirv::{emit_compute_from_words, sample_fma_gfx10_words};
use victory_vk::{ComputePipeline, ComputePushConstants, ThreadCommandPool, VkDeviceContext};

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
        .expect("pipe spirv bytes");
    let out = child.wait_with_output().expect("wait spirv-val");
    assert!(
        out.status.success(),
        "spirv-val failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn spirv_compute_runs_on_radv() {
    let gfx10_words = sample_fma_gfx10_words();
    let spv = emit_compute_from_words(&gfx10_words, [64, 1, 1]).expect("emit SPIR-V 1.6");
    validate_spirv_1_6(spv.as_bytes());

    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    eprintln!(
        "Running RDNA2->SPIR-V 1.6 compute on Vulkan GPU: {} (family {})",
        ctx.device_name, ctx.queue_family_index
    );

    const N: usize = 256;
    let byte_len = (N * std::mem::size_of::<f32>()) as u64;
    let mut in_buf = ctx.alloc_host_bda_buffer(byte_len).expect("alloc in_buf");
    let mut out_buf = ctx.alloc_host_bda_buffer(byte_len).expect("alloc out_buf");

    let input: Vec<f32> = (0..N).map(|i| i as f32 * 0.5 - 10.0).collect();
    in_buf.write_slice(&input).expect("write input");
    out_buf.write_slice(&vec![0.0f32; N]).expect("zero output");

    let pipeline = ComputePipeline::from_spirv(
        Arc::clone(&ctx),
        &spv.words,
        spv.push_constant_size,
    )
    .expect("create compute pipeline");

    let mut pool = ThreadCommandPool::new(Arc::clone(&ctx)).expect("create cmd pool");
    let cmd = pool.begin_primary().expect("begin cmd");
    let pc = ComputePushConstants {
        arg0: in_buf.device_address,
        arg1: out_buf.device_address,
        count: N as u32,
        ..Default::default()
    };
    pipeline.cmd_bind_and_dispatch(cmd, &pc, [(N as u32) / 64, 1, 1]);
    pool.end(cmd).expect("end cmd");

    let tv = ctx.submit_one(cmd).expect("submit");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait timeline");

    let output: Vec<f32> = out_buf.read_slice(N).expect("read output");
    for (i, (&x, &y)) in input.iter().zip(output.iter()).enumerate() {
        let expected = x * 2.0 + 1.0;
        assert!(
            (y - expected).abs() < 1e-5,
            "mismatch at index {i}: input={x}, got={y}, expected={expected}"
        );
    }
}

#[test]
fn parallel_command_recording() {
    let spv = emit_compute_from_words(&sample_fma_gfx10_words(), [64, 1, 1]).expect("emit SPIR-V");
    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    let pipeline = Arc::new(
        ComputePipeline::from_spirv(Arc::clone(&ctx), &spv.words, spv.push_constant_size)
            .expect("create pipeline"),
    );

    const THREADS: usize = 4;
    const N: usize = 128;
    let byte_len = (N * std::mem::size_of::<f32>()) as u64;

    let mut inputs = Vec::with_capacity(THREADS);
    let mut outputs = Vec::with_capacity(THREADS);
    let mut expected_all = Vec::with_capacity(THREADS);

    for t in 0..THREADS {
        let mut in_buf = ctx.alloc_host_bda_buffer(byte_len).expect("alloc in");
        let mut out_buf = ctx.alloc_host_bda_buffer(byte_len).expect("alloc out");
        let data: Vec<f32> = (0..N).map(|i| (t * N + i) as f32).collect();
        in_buf.write_slice(&data).expect("write in");
        out_buf.write_slice(&vec![0.0f32; N]).expect("zero out");
        expected_all.push(data);
        inputs.push(in_buf);
        outputs.push(out_buf);
    }

    // Record 4 command buffers simultaneously on 4 worker threads with zero shared recording locks.
    let mut handles = Vec::with_capacity(THREADS);
    for t in 0..THREADS {
        let ctx_t = Arc::clone(&ctx);
        let pipe_t = Arc::clone(&pipeline);
        let in_addr = inputs[t].device_address;
        let out_addr = outputs[t].device_address;
        handles.push(std::thread::spawn(move || {
            let mut pool = ThreadCommandPool::new(ctx_t).expect("thread cmd pool");
            let cmd = pool.begin_primary().expect("begin primary");
            let pc = ComputePushConstants {
                arg0: in_addr,
                arg1: out_addr,
                count: N as u32,
                ..Default::default()
            };
            pipe_t.cmd_bind_and_dispatch(cmd, &pc, [(N as u32) / 64, 1, 1]);
            pool.end(cmd).expect("end cmd");
            (pool, cmd as usize)
        }));
    }

    let mut recorded = Vec::with_capacity(THREADS);
    let mut cmds = Vec::with_capacity(THREADS);
    for h in handles {
        let (pool, cmd_addr) = h.join().expect("thread join");
        cmds.push(cmd_addr as *mut std::ffi::c_void);
        recorded.push(pool);
    }

    let tv = ctx.submit_batch(&cmds).expect("submit 4 cmds in batch");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait batch");
    drop(recorded);

    for (t, out_buf) in outputs.iter().enumerate() {
        let got: Vec<f32> = out_buf.read_slice(N).expect("read out");
        for (i, (&x, &y)) in expected_all[t].iter().zip(got.iter()).enumerate() {
            let expected = x * 2.0 + 1.0;
            assert!(
                (y - expected).abs() < 1e-5,
                "thread {t} mismatch at {i}: got={y}, expected={expected}"
            );
        }
    }
}
