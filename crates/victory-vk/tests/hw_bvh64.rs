use std::sync::Arc;

use victory_shader::spirv::emit_bvh64_test_compute;
use victory_vk::{ComputePipeline, ComputePushConstants, ThreadCommandPool, VkDeviceContext};

fn pack_ray_input(
    node_ptr: u64,
    tmax: f32,
    origin: [f32; 3],
    dir: [f32; 3],
) -> [u32; 12] {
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
fn hw_bvh64_box_and_triangle_on_radv() {
    let spv = emit_bvh64_test_compute([64, 1, 1]);
    let ctx = VkDeviceContext::new_compute_only().expect("create Vulkan 1.4 context");
    let pipeline =
        ComputePipeline::from_spirv(Arc::clone(&ctx), &spv.words, spv.push_constant_size)
            .expect("create RADV.bvh64 compute pipeline");

    // Allocate 4 KiB of BDA memory for 128-byte aligned BVH nodes:
    // - node at offset 0 (256B aligned): box32 node (kind 5) with 4 child pointers + 4 AABBs
    // - node at offset 256 (256B aligned): triangle node (kind 0) with 1 triangle
    let mut bvh_buf = ctx.alloc_host_bda_buffer(4096).expect("alloc bvh buffer");
    let base_va = bvh_buf.device_address;
    assert_eq!(base_va & 255, 0, "bvh buffer should be >=256B aligned");

    let mut bvh_words = vec![0u32; 4096 / 4];

    // Box32 node at word offset 0 (byte 0):
    // Children 0..3: two hits (at t=2.0 and t=1.0), two misses.
    let child_hit_far = 0x104u32;
    let child_miss_x = 0x204u32;
    let child_hit_near = 0x304u32;
    let child_empty = 0xffff_ffffu32;
    bvh_words[0] = child_hit_far;
    bvh_words[1] = child_miss_x;
    bvh_words[2] = child_hit_near;
    bvh_words[3] = child_empty;

    // AABB layout: for each child b in 0..4, 6 floats: min_x, min_y, min_z, max_x, max_y, max_z.
    // Ray starts at (0, 0, 0) along +Z (0, 0, 1), tmax = 10.0.
    let boxes: [[f32; 6]; 4] = [
        [-1.0, -1.0, 2.0, 1.0, 1.0, 3.0],     // hit at t = 2.0
        [5.0, -1.0, 1.0, 6.0, 1.0, 2.0],      // miss in X
        [-1.0, -1.0, 1.0, 1.0, 1.0, 1.5],     // hit at t = 1.0 (nearest!)
        [-1.0, -1.0, 0.5, 1.0, 1.0, 0.8],     // invalid child pointer 0xffffffff
    ];
    for (b, aabb) in boxes.iter().enumerate() {
        for (k, &v) in aabb.iter().enumerate() {
            bvh_words[4 + b * 6 + k] = v.to_bits();
        }
    }

    // Triangle node at byte 256 (word offset 64, node offset in 8-byte units = 32):
    // Vertices: v0 = (-1, -1, 2), v1 = (2, -1, 2), v2 = (-1, 2, 2) -> ray hits at z = 2.0
    // Byte 60 (word 64 + 15 = 79): vertex order bits [i=1, j=2] -> (2 << 2) | 1 = 9
    let tri_base = 256 / 4;
    let verts: [[f32; 3]; 3] = [[-1.0, -1.0, 2.0], [2.0, -1.0, 2.0], [-1.0, 2.0, 2.0]];
    for (vi, v) in verts.iter().enumerate() {
        for (axis, &val) in v.iter().enumerate() {
            bvh_words[tri_base + vi * 3 + axis] = val.to_bits();
        }
    }
    bvh_words[tri_base + 15] = 0x09;

    bvh_buf.write_slice(&bvh_words).expect("write bvh nodes");

    // 2 test rays: ray 0 tests box32 node (offset 0, kind 5); ray 1 tests triangle node (offset 256 -> (256>>3)|0 = 32)
    let rays = [
        pack_ray_input(5, 10.0, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        pack_ray_input(256 >> 3, 10.0, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ];
    let flat_rays: Vec<u32> = rays.iter().flat_map(|r| r.iter().copied()).collect();
    let mut in_buf = ctx
        .alloc_host_bda_buffer((flat_rays.len() * 4) as u64)
        .expect("alloc ray input");
    let mut out_buf = ctx
        .alloc_host_bda_buffer(2 * 16)
        .expect("alloc ray output");
    in_buf.write_slice(&flat_rays).expect("write rays");
    out_buf.write_slice(&[0u32; 8]).expect("zero outputs");

    let desc_w1_flags = 1u64 << 31; // BOX_SORT
    let desc_w3_flags = u64::from((8u32 << 28) | (1u32 << 24) | 0x3ff) << 32;
    let pc = ComputePushConstants {
        arg0: in_buf.device_address,
        arg1: out_buf.device_address,
        arg2: base_va,
        arg3: desc_w1_flags | desc_w3_flags,
        count: 2,
        _pad: 0,
    };

    let mut pool = ThreadCommandPool::new(Arc::clone(&ctx)).expect("create cmd pool");
    let cmd = pool.begin_primary().expect("begin cmd");
    pipeline.cmd_bind_and_dispatch(cmd, &pc, [1, 1, 1]);
    pool.end(cmd).expect("end cmd");

    let tv = ctx.submit_one(cmd).expect("submit");
    ctx.wait_timeline(tv, 5_000_000_000).expect("wait timeline");

    let out: Vec<u32> = out_buf.read_slice(8).expect("read hw bvh results");
    let box_res = &out[0..4];
    let tri_res = &out[4..8];
    let tri_floats = [0, 1, 2, 3].map(|i| f32::from_bits(tri_res[i]));
    eprintln!(
        "RADV.bvh64 on {}: box_res={box_res:#x?}, tri_res={tri_floats:?}",
        ctx.device_name,
    );

    assert_eq!(
        box_res[0], child_hit_near,
        "nearest hit child should come first: {box_res:#x?}"
    );
    assert_eq!(
        box_res[1], child_hit_far,
        "second hit child should come second: {box_res:#x?}"
    );
    assert_eq!(box_res[2], 0xffff_ffff);
    assert_eq!(box_res[3], 0xffff_ffff);

    let t = f32::from_bits(tri_res[0]) / f32::from_bits(tri_res[1]);
    let u = f32::from_bits(tri_res[2]) / f32::from_bits(tri_res[1]);
    let v = f32::from_bits(tri_res[3]) / f32::from_bits(tri_res[1]);
    assert!(
        (t - 2.0).abs() < 1e-4 && (u - 1.0 / 3.0).abs() < 1e-4 && (v - 1.0 / 3.0).abs() < 1e-4,
        "triangle barycentrics mismatch: t={t}, u={u}, v={v}, raw={tri_res:#x?}"
    );
}
