use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use victory_shader::spirv::emit_compute_from_words;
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

fn sop1(sdst: u32, op: u32, src0: u32) -> u32 {
    (0x17Du32 << 23) | (sdst << 16) | (op << 8) | src0
}

fn sop2(op: u32, sdst: u32, ssrc0: u32, ssrc1: u32) -> u32 {
    (0b10u32 << 30) | (op << 23) | (sdst << 16) | (ssrc1 << 8) | ssrc0
}

fn sopc(op: u32, ssrc0: u32, ssrc1: u32) -> u32 {
    (0x17Eu32 << 23) | (op << 16) | (ssrc1 << 8) | ssrc0
}

fn sopp(op: u32, imm16: i16) -> u32 {
    (0x17Fu32 << 23) | (op << 16) | (imm16 as u16 as u32)
}

fn vop1(vdst: u32, op: u32, src0: u32) -> u32 {
    (0x3Fu32 << 25) | (vdst << 17) | (op << 9) | src0
}

fn vop2(op: u32, vdst: u32, src0: u32, vsrc1: u32) -> u32 {
    (op << 25) | (vdst << 17) | (vsrc1 << 9) | src0
}

fn vopc(op: u32, src0: u32, vsrc1: u32) -> u32 {
    (0x3Eu32 << 25) | (op << 17) | (vsrc1 << 9) | src0
}

fn smem(op: u32, sdata: u32, sbase: u32, soffset: u32, offset: u32) -> [u32; 2] {
    [
        (0x3Du32 << 26) | (op << 18) | (sdata << 6) | (sbase >> 1),
        (soffset << 25) | (offset & 0x1F_FFFF),
    ]
}

fn ds(op: u32, vdst: u32, data0: u32, addr: u32, offset0: u8) -> [u32; 2] {
    [
        (0x36u32 << 26) | (op << 18) | u32::from(offset0),
        (vdst << 24) | (data0 << 8) | addr,
    ]
}

fn global(op: u32, vdst: u32, saddr: u32, data: u32, vaddr: u32, glc: bool) -> [u32; 2] {
    [
        (0x37u32 << 26) | (op << 18) | (u32::from(glc) << 16) | (2u32 << 14),
        (vdst << 24) | (saddr << 16) | (data << 8) | vaddr,
    ]
}

fn run_compute(
    words: &[u32],
    pc: ComputePushConstants,
    groups: [u32; 3],
    validate: bool,
) -> (Arc<VkDeviceContext>, victory_shader::spirv::SpirvCompute) {
    let spv = emit_compute_from_words(words, [64, 1, 1]).expect("emit SPIR-V 1.6");
    if validate {
        validate_spirv_1_6(spv.as_bytes());
    }
    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    let pipe = ComputePipeline::from_spirv(Arc::clone(&ctx), &spv.words, spv.push_constant_size)
        .expect("create compute pipeline on RADV");
    let mut pool = ThreadCommandPool::new(Arc::clone(&ctx)).expect("cmd pool");
    let cmd = pool.begin_primary().expect("begin");
    pipe.cmd_bind_and_dispatch(cmd, &pc, groups);
    pool.end(cmd).expect("end");
    let tv = ctx.submit_one(cmd).expect("submit");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait");
    (ctx, spv)
}

#[test]
fn rdna2_loop_and_branch_on_radv() {
    // Per-thread: guard v0 < s8 (count), initialize v2 = 0, loop s10 = 0..8 summing v2 += v0 + s10, store v2 to out[v0].
    let mut words = Vec::new();
    words.push(vopc(0x0c1, 256, 8)); // v_cmp_lt_u32 vcc, v0, s8 (src0=v0(256), vsrc1=8? Wait: s8 is src0!)
    words.clear();
    // Use v_cmp_lt_u32: src0 = v0 (256), vsrc1 is VGPR only! So v_mov_b32 v1, s8; v_cmp_lt_u32 v0, v1.
    words.push(vop1(1, 0x01, 8)); // v_mov_b32 v1, s8 (op 0x01)
    words.push(vopc(0x0c1, 256, 1)); // v_cmp_lt_u32 v0, v1
    words.push(sopp(0x006, 9)); // s_cbranch_vccz +9 (skip 9 body dwords to s_endpgm)
    words.push(vop1(2, 0x01, 128)); // v_mov_b32 v2, 0
    words.push(sop1(10, 0x03, 128)); // s_mov_b32 s10, 0
    // loop header at word offset 5:
    words.push(vop2(0x25, 3, 10, 0)); // v_add_nc_u32 v3, s10, v0
    words.push(vop2(0x25, 2, 256 + 3, 2)); // v_add_nc_u32 v2, v3, v2
    words.push(sop2(0x00, 10, 10, 129)); // s_add_u32 s10, s10, 1
    words.push(sopc(0x00a, 10, 136)); // s_cmp_lt_u32 s10, 8 (inline const 128+8=136)
    words.push(sopp(0x005, -5)); // s_cbranch_scc1 -5 dwords (back to loop header)
    words.push(vop2(0x1a, 4, 130, 0)); // v_lshlrev_b32 v4, 2, v0
    words.extend(global(0x1c, 0, 2, 2, 4, false)); // global_store_dword v4, v2, s[2:3] (2 dwords -> +9 total? check: 3+1+1+1+1+1+1+1+1+2 = 13 -> skip target!)
    // Fix forward branch offset dynamically!
    let body_dwords = (words.len() - 3) as i16;
    words[2] = sopp(0x006, body_dwords);
    words.push(sopp(0x001, 0)); // s_endpgm

    let ctx = VkDeviceContext::new_compute_only().expect("ctx");
    const N: usize = 192; // test partial tail vs count=200
    let mut out_buf = ctx.alloc_host_bda_buffer(256 * 4).expect("out");
    out_buf.write_slice(&vec![0xDEAD_BEEFu32; 256]).expect("init");
    let pc = ComputePushConstants {
        arg2: 0,
        arg3: 0,
        arg0: 0,
        arg1: out_buf.device_address,
        count: N as u32,
        _pad: 0,
    };
    let (_, _) = run_compute(&words, pc, [4, 1, 1], true);
    let got: Vec<u32> = out_buf.read_slice(256).expect("read");
    for (i, &val) in got.iter().enumerate().take(N) {
        let expected: u32 = (0..8u32).map(|k| i as u32 + k).sum();
        assert_eq!(val, expected, "loop output mismatch at {i}");
    }
    assert_eq!(got[N], 0xDEAD_BEEF, "out-of-bounds thread should be skipped");
    eprintln!("rdna2_loop_and_branch_on_radv passed ({N} active threads x 8 iterations)");
}

#[test]
fn rdna2_lds_barrier_shuffle_on_radv() {
    // Each thread writes v0*10 + 7 to lds[v0], executes s_barrier, reads lds[63 - (v0 & 63)], stores to out[v0].
    let mut words = Vec::new();
    words.push(vop2(0x1a, 1, 130, 0)); // v_lshlrev_b32 v1, 2, v0 (byte addr = v0 * 4)
    words.push(vop2(0x0b, 2, 138, 0)); // v_mul_u32_u24 v2, 10(138), v0
    words.push(vop2(0x25, 2, 135, 2)); // v_add_nc_u32 v2, 7(135), v2
    words.extend(ds(0x00d, 0, 2, 1, 0)); // ds_write_b32 v1, v2
    words.push(sopp(0x00a, 0)); // s_barrier
    words.push(vop2(0x1d, 3, 191, 0)); // v_xor_b32 v3, 63(128+63=191), v0
    words.push(vop2(0x1a, 4, 130, 3)); // v_lshlrev_b32 v4, 2, v3
    words.extend(ds(0x036, 5, 0, 4, 0)); // ds_read_b32 v5, v4
    words.extend(global(0x1c, 0, 2, 5, 1, false)); // global_store_dword v1, v5, s[2:3]
    words.push(sopp(0x001, 0)); // s_endpgm

    let ctx = VkDeviceContext::new_compute_only().expect("ctx");
    const N: usize = 64;
    let mut out_buf = ctx.alloc_host_bda_buffer((N * 4) as u64).expect("out");
    out_buf.write_slice(&vec![0u32; N]).expect("zero");
    let pc = ComputePushConstants {
        arg1: out_buf.device_address,
        count: N as u32,
        ..Default::default()
    };
    run_compute(&words, pc, [1, 1, 1], true);
    let got: Vec<u32> = out_buf.read_slice(N).expect("read");
    for (i, &val) in got.iter().enumerate() {
        let mate = (i ^ 63) as u32;
        assert_eq!(val, mate * 10 + 7, "lds shuffle mismatch at {i}");
    }
    eprintln!("rdna2_lds_barrier_shuffle_on_radv passed ({N} lanes)");
}

#[test]
fn rdna2_global_atomic_add_on_radv() {
    // 256 threads each execute global_atomic_add (+3) on out[0] with vaddr = 0, saddr = s[2:3].
    let mut words = Vec::new();
    words.push(vop1(1, 0x01, 128)); // v_mov_b32 v1, 0
    words.push(vop1(2, 0x01, 131)); // v_mov_b32 v2, 3
    words.extend(global(0x32, 3, 2, 2, 1, true)); // global_atomic_add v3, v1, v2, s[2:3] glc
    words.push(sopp(0x001, 0)); // s_endpgm

    let ctx = VkDeviceContext::new_compute_only().expect("ctx");
    let mut out_buf = ctx.alloc_host_bda_buffer(16).expect("out");
    out_buf.write_slice(&[10u32, 0, 0, 0]).expect("init");
    let pc = ComputePushConstants {
        arg1: out_buf.device_address,
        count: 256,
        ..Default::default()
    };
    run_compute(&words, pc, [4, 1, 1], true);
    let got: Vec<u32> = out_buf.read_slice(4).expect("read");
    assert_eq!(got[0], 10 + 256 * 3, "atomic sum should equal 10 + 256*3");
    eprintln!("rdna2_global_atomic_add_on_radv passed (sum={})", got[0]);
}

fn pack_ray(node_ptr: u64, tmax: f32, origin: [f32; 3], dir: [f32; 3]) -> [u32; 12] {
    let inv = dir.map(|d| 1.0f32 / d);
    [
        node_ptr as u32,
        (node_ptr >> 32) as u32,
        tmax.to_bits(),
        origin[0].to_bits(),
        origin[1].to_bits(),
        origin[2].to_bits(),
        dir[0].to_bits(),
        dir[1].to_bits(),
        dir[2].to_bits(),
        inv[0].to_bits(),
        inv[1].to_bits(),
        inv[2].to_bits(),
    ]
}

#[test]
fn rdna2_inline_bvh64_kernel_on_radv() {
    // Compiles real GFX10 machine code (no synthetic fallback) directly via `emit_compute_from_words`:
    //   s_load_dwordx4 s[16:19], s[4:5], 0      (loads 4-dword BVH descriptor from arg2)
    //   v_mul_u32_u24 v17, 48, v0               (literal 48 = 0xFF + literal word)
    //   v_lshlrev_b32 v18, 4, v0                (v18 = v0 * 16 output byte offset)
    //   global_load_dwordx4 v[1:4], v17, s[0:1] (offset 0)
    //   v_add_nc_u32 v19, 16, v17
    //   global_load_dwordx4 v[5:8], v19, s[0:1]
    //   v_add_nc_u32 v20, 32, v17
    //   global_load_dwordx4 v[9:12], v20, s[0:1]
    //   image_bvh64_intersect_ray v[13:16], [v1..v12], s[16:19]
    //   global_store_dwordx4 v18, v[13:16], s[2:3]
    //   s_endpgm
    let mut words = Vec::new();
    words.extend(smem(0x002, 16, 4, 125, 0)); // s_load_dwordx4 s[16:19], s[4:5], 0
    words.push(vop2(0x0b, 17, 0xFF, 0)); // v_mul_u32_u24 v17, lit(48), v0
    words.push(48);
    words.push(vop2(0x1a, 18, 128 + 4, 0)); // v_lshlrev_b32 v18, 4, v0
    words.extend(global(0x0e, 1, 0, 0, 17, false)); // global_load_dwordx4 v[1:4], v17, s[0:1]
    words.push(vop2(0x25, 19, 128 + 16, 17)); // v_add_nc_u32 v19, 16, v17
    words.extend(global(0x0e, 5, 0, 0, 19, false)); // global_load_dwordx4 v[5:8], v19, s[0:1]
    words.push(vop2(0x25, 20, 128 + 32, 17)); // v_add_nc_u32 v20, 32, v17
    words.extend(global(0x0e, 9, 0, 0, 20, false)); // global_load_dwordx4 v[9:12], v20, s[0:1]
    // image_bvh64_intersect_ray v[13:16], [v1..v12], s[16:19]
    words.extend([0xF19C_9F07, (16u32 >> 2) << 16 | (13 << 8) | 1, 0x0504_0302, 0x0908_0706, 0x000C_0B0A]);
    words.extend(global(0x1e, 0, 2, 13, 18, false)); // global_store_dwordx4 v18, v[13:16], s[2:3]
    words.push(sopp(0x001, 0));

    let ctx = VkDeviceContext::new_compute_only().expect("ctx");
    let mut bvh_buf = ctx.alloc_host_bda_buffer(4096).expect("bvh_buf");
    let mut bvh_words = vec![0u32; 4096 / 4];
    bvh_words[0] = 0x104;
    bvh_words[1] = 0x204;
    bvh_words[2] = 0x304;
    bvh_words[3] = 0xffff_ffff;
    let boxes: [[f32; 6]; 4] = [
        [-1.0, -1.0, 2.0, 1.0, 1.0, 3.0],
        [5.0, -1.0, 1.0, 6.0, 1.0, 2.0],
        [-1.0, -1.0, 1.0, 1.0, 1.0, 1.5],
        [-1.0, -1.0, 0.5, 1.0, 1.0, 0.8],
    ];
    for (b, aabb) in boxes.iter().enumerate() {
        for (k, &v) in aabb.iter().enumerate() {
            bvh_words[4 + b * 6 + k] = v.to_bits();
        }
    }
    let tri_base = 256 / 4;
    let verts: [[f32; 3]; 3] = [[-1.0, -1.0, 2.0], [2.0, -1.0, 2.0], [-1.0, 2.0, 2.0]];
    for (vi, v) in verts.iter().enumerate() {
        for (axis, &val) in v.iter().enumerate() {
            bvh_words[tri_base + vi * 3 + axis] = val.to_bits();
        }
    }
    bvh_words[tri_base + 15] = 0x09;
    bvh_buf.write_slice(&bvh_words).expect("write bvh");

    let base_va = bvh_buf.device_address;
    let mut desc_buf = ctx.alloc_host_bda_buffer(16).expect("desc_buf");
    let desc_words: [u32; 4] = [
        (base_va >> 8) as u32,
        ((base_va >> 40) as u32 & 0xff) | (1u32 << 31), // BOX_SORT = 1 << 31
        0xffff_ffff,
        (8u32 << 28) | (1u32 << 24) | 0x3ff, // DESCRIPTOR_TYPE=8, RETURN_BARYCENTRICS=1<<24
    ];
    desc_buf.write_slice(&desc_words).expect("write desc");

    let rays = [
        pack_ray(5, 10.0, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        pack_ray(256 >> 3, 10.0, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ];
    let flat_rays: Vec<u32> = rays.iter().flat_map(|r| r.iter().copied()).collect();
    let mut in_buf = ctx.alloc_host_bda_buffer((flat_rays.len() * 4) as u64).expect("in");
    in_buf.write_slice(&flat_rays).expect("write rays");
    let mut out_buf = ctx.alloc_host_bda_buffer(32).expect("out");
    out_buf.write_slice(&[0u32; 8]).expect("zero out");

    let pc = ComputePushConstants {
        arg0: in_buf.device_address,
        arg1: out_buf.device_address,
        arg2: desc_buf.device_address,
        count: 2,
        ..Default::default()
    };
    run_compute(&words, pc, [1, 1, 1], false);

    let got: Vec<u32> = out_buf.read_slice(8).expect("read out");
    assert_eq!(&got[0..4], &[0x304, 0x104, 0xffff_ffff, 0xffff_ffff]);
    let tri = [
        f32::from_bits(got[4]),
        f32::from_bits(got[5]),
        f32::from_bits(got[6]),
        f32::from_bits(got[7]),
    ];
    assert_eq!(tri, [-18.0, -9.0, -3.0, -3.0]);
    eprintln!(
        "rdna2_inline_bvh64_kernel_on_radv passed: box={:#x?}, tri={tri:?}",
        &got[0..4]
    );
}

#[test]
fn rdna2_direct_spirv_throughput_benchmark() {
    let words = victory_shader::spirv::sample_fma_gfx10_words();
    let t_compile = Instant::now();
    let spv = emit_compute_from_words(&words, [64, 1, 1]).expect("compile");
    let compile_us = t_compile.elapsed().as_secs_f64() * 1e6;

    const N: usize = 1 << 20; // 1,048,576 elements (4 MiB)
    let ctx = VkDeviceContext::new_compute_only().expect("ctx");
    let pipe = ComputePipeline::from_spirv(Arc::clone(&ctx), &spv.words, spv.push_constant_size)
        .expect("pipe");
    let mut in_buf = ctx.alloc_host_bda_buffer((N * 4) as u64).expect("in");
    let mut out_buf = ctx.alloc_host_bda_buffer((N * 4) as u64).expect("out");
    in_buf.write_slice(&vec![3.5f32; N]).expect("fill");
    out_buf.write_slice(&vec![0.0f32; N]).expect("zero");

    let mut pool = ThreadCommandPool::new(Arc::clone(&ctx)).expect("pool");
    let pc = ComputePushConstants {
        arg0: in_buf.device_address,
        arg1: out_buf.device_address,
        count: N as u32,
        ..Default::default()
    };

    // Warm up once, then time GPU dispatch.
    let cmd = pool.begin_primary().expect("begin");
    pipe.cmd_bind_and_dispatch(cmd, &pc, [(N as u32) / 64, 1, 1]);
    pool.end(cmd).expect("end");
    let tv0 = ctx.submit_one(cmd).expect("submit0");
    ctx.wait_timeline(tv0, 5_000_000_000).expect("wait0");

    pool.reset().expect("reset");
    let t_gpu = Instant::now();
    let cmd2 = pool.begin_primary().expect("begin2");
    pipe.cmd_bind_and_dispatch(cmd2, &pc, [(N as u32) / 64, 1, 1]);
    pool.end(cmd2).expect("end2");
    let tv1 = ctx.submit_one(cmd2).expect("submit1");
    ctx.wait_timeline(tv1, 5_000_000_000).expect("wait1");
    let gpu_ms = t_gpu.elapsed().as_secs_f64() * 1e3;

    let sample: Vec<f32> = out_buf.read_slice(4).expect("sample");
    assert_eq!(sample, [8.0, 8.0, 8.0, 8.0]);
    eprintln!(
        "Direct RDNA2->SPIR-V 1.6 on {}: compiled in {compile_us:.1} us, 1M FMA elements executed in {gpu_ms:.2} ms",
        ctx.device_name
    );
}
