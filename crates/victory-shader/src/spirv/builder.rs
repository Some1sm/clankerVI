//! Zero-dependency SPIR-V 1.6 binary module builder.
//!
//! Emits validated Vulkan 1.4 compute modules using the `PhysicalStorageBuffer64`
//! addressing model so GFX10/RDNA2 kernels can directly dereference 64-bit GPU
//! buffer device addresses passed via push constants.

use std::collections::HashMap;

pub const SPIRV_MAGIC: u32 = 0x0723_0203;
pub const SPIRV_VERSION_1_6: u32 = 0x0001_0600;
const GENERATOR_ID: u32 = 0x5649_0001;

// SPIR-V opcodes
const OP_EXT_INST_IMPORT: u16 = 11;
const OP_EXT_INST: u16 = 12;
const OP_MEMORY_MODEL: u16 = 14;
const OP_ENTRY_POINT: u16 = 15;
const OP_EXECUTION_MODE: u16 = 16;
const OP_CAPABILITY: u16 = 17;
const OP_TYPE_VOID: u16 = 19;
const OP_TYPE_BOOL: u16 = 20;
const OP_TYPE_INT: u16 = 21;
const OP_TYPE_FLOAT: u16 = 22;
const OP_TYPE_VECTOR: u16 = 23;
const OP_TYPE_IMAGE: u16 = 25;
const OP_TYPE_SAMPLER: u16 = 26;
const OP_TYPE_SAMPLED_IMAGE: u16 = 27;
const OP_TYPE_ARRAY: u16 = 28;
const OP_TYPE_RUNTIME_ARRAY: u16 = 29;
const OP_TYPE_STRUCT: u16 = 30;
const OP_TYPE_POINTER: u16 = 32;
const OP_TYPE_FUNCTION: u16 = 33;
const OP_CONSTANT_TRUE: u16 = 41;
const OP_CONSTANT_FALSE: u16 = 42;
const OP_CONSTANT: u16 = 43;
const OP_FUNCTION: u16 = 54;
const OP_FUNCTION_END: u16 = 56;
const OP_VARIABLE: u16 = 59;
const OP_LOAD: u16 = 61;
const OP_STORE: u16 = 62;
const OP_ACCESS_CHAIN: u16 = 65;
const OP_DECORATE: u16 = 71;
const OP_MEMBER_DECORATE: u16 = 72;
const OP_VECTOR_SHUFFLE: u16 = 79;
const OP_COMPOSITE_CONSTRUCT: u16 = 80;
const OP_COMPOSITE_EXTRACT: u16 = 81;
const OP_SAMPLED_IMAGE: u16 = 86;
const OP_IMAGE_SAMPLE_IMPLICIT_LOD: u16 = 87;
const OP_IMAGE_SAMPLE_EXPLICIT_LOD: u16 = 88;
const OP_IMAGE_FETCH: u16 = 95;
const OP_CONVERT_F_TO_U: u16 = 109;
const OP_CONVERT_F_TO_S: u16 = 110;
const OP_CONVERT_S_TO_F: u16 = 111;
const OP_CONVERT_U_TO_F: u16 = 112;
const OP_U_CONVERT: u16 = 113;
const OP_S_CONVERT: u16 = 114;
const OP_CONVERT_U_TO_PTR: u16 = 120;
const OP_BITCAST: u16 = 124;
const OP_F_NEGATE: u16 = 127;
const OP_I_ADD: u16 = 128;
const OP_F_ADD: u16 = 129;
const OP_I_SUB: u16 = 130;
const OP_F_SUB: u16 = 131;
const OP_I_MUL: u16 = 132;
const OP_F_MUL: u16 = 133;
const OP_F_DIV: u16 = 136;
const OP_LOGICAL_OR: u16 = 166;
const OP_LOGICAL_AND: u16 = 167;
const OP_LOGICAL_NOT: u16 = 168;
const OP_SELECT: u16 = 169;
const OP_I_EQUAL: u16 = 170;
const OP_I_NOT_EQUAL: u16 = 171;
const OP_U_GREATER_THAN: u16 = 172;
const OP_S_GREATER_THAN: u16 = 173;
const OP_S_GREATER_THAN_EQUAL: u16 = 175;
const OP_U_LESS_THAN: u16 = 176;
const OP_S_LESS_THAN: u16 = 177;
const OP_U_LESS_THAN_EQUAL: u16 = 178;
const OP_S_LESS_THAN_EQUAL: u16 = 179;
const OP_U_GREATER_THAN_EQUAL: u16 = 174;
const OP_F_ORD_EQUAL: u16 = 180;
const OP_F_ORD_NOT_EQUAL: u16 = 182;
const OP_F_ORD_LESS_THAN: u16 = 184;
const OP_F_ORD_GREATER_THAN: u16 = 186;
const OP_F_ORD_LESS_THAN_EQUAL: u16 = 188;
const OP_F_ORD_GREATER_THAN_EQUAL: u16 = 190;
const OP_SHIFT_RIGHT_LOGICAL: u16 = 194;
const OP_SHIFT_RIGHT_ARITHMETIC: u16 = 195;
const OP_SHIFT_LEFT_LOGICAL: u16 = 196;
const OP_BITWISE_OR: u16 = 197;
const OP_BITWISE_XOR: u16 = 198;
const OP_BITWISE_AND: u16 = 199;
const OP_BITWISE_NOT: u16 = 200;
const OP_BIT_FIELD_INSERT: u16 = 201;
const OP_BIT_FIELD_S_EXTRACT: u16 = 202;
const OP_BIT_FIELD_U_EXTRACT: u16 = 203;
const OP_CONTROL_BARRIER: u16 = 224;
const OP_ATOMIC_EXCHANGE: u16 = 229;
const OP_ATOMIC_I_ADD: u16 = 234;
const OP_ATOMIC_I_SUB: u16 = 235;
const OP_ATOMIC_S_MIN: u16 = 236;
const OP_ATOMIC_U_MIN: u16 = 237;
const OP_ATOMIC_S_MAX: u16 = 238;
const OP_ATOMIC_U_MAX: u16 = 239;
const OP_ATOMIC_AND: u16 = 240;
const OP_ATOMIC_OR: u16 = 241;
const OP_ATOMIC_XOR: u16 = 242;
const OP_LOOP_MERGE: u16 = 246;
const OP_SELECTION_MERGE: u16 = 247;
const OP_LABEL: u16 = 248;
const OP_BRANCH: u16 = 249;
const OP_BRANCH_CONDITIONAL: u16 = 250;
const OP_KILL: u16 = 252;
const OP_RETURN: u16 = 253;
const OP_GROUP_NON_UNIFORM_BROADCAST_FIRST: u16 = 338;

// SPIR-V enums
pub const CAP_SHADER: u32 = 1;
pub const CAP_INT64: u32 = 11;
pub const CAP_GROUP_NON_UNIFORM: u32 = 61;
pub const CAP_GROUP_NON_UNIFORM_BALLOT: u32 = 64;
pub const CAP_SHADER_NON_UNIFORM: u32 = 5301;
pub const CAP_RUNTIME_DESCRIPTOR_ARRAY: u32 = 5302;
pub const CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING: u32 = 5307;
pub const CAP_PHYSICAL_STORAGE_BUFFER_ADDRESSES: u32 = 5347;

pub const ADDR_LOGICAL: u32 = 0;
pub const ADDR_PHYSICAL_STORAGE_BUFFER64: u32 = 5348;
pub const MEM_GLSL450: u32 = 1;

pub const EXEC_MODEL_VERTEX: u32 = 0;
pub const EXEC_MODEL_FRAGMENT: u32 = 4;
pub const EXEC_MODEL_GL_COMPUTE: u32 = 5;
pub const EXEC_MODE_ORIGIN_UPPER_LEFT: u32 = 7;
pub const EXEC_MODE_LOCAL_SIZE: u32 = 17;

pub const STORAGE_UNIFORM_CONSTANT: u32 = 0;
pub const STORAGE_INPUT: u32 = 1;
pub const STORAGE_UNIFORM: u32 = 2;
pub const STORAGE_OUTPUT: u32 = 3;
pub const STORAGE_WORKGROUP: u32 = 4;
pub const STORAGE_FUNCTION: u32 = 7;
pub const STORAGE_PUSH_CONSTANT: u32 = 9;
pub const STORAGE_PHYSICAL_STORAGE_BUFFER: u32 = 5349;

pub const DEC_BLOCK: u32 = 2;
pub const DEC_BUILTIN: u32 = 11;
pub const DEC_LOCATION: u32 = 30;
pub const DEC_BINDING: u32 = 33;
pub const DEC_DESCRIPTOR_SET: u32 = 34;
pub const DEC_OFFSET: u32 = 35;
pub const DEC_NON_UNIFORM: u32 = 5300;

pub const DIM_2D: u32 = 1;
pub const IMAGE_FORMAT_UNKNOWN: u32 = 0;
pub const IMAGE_OPERANDS_LOD_MASK: u32 = 0x2;

pub const BUILTIN_POSITION: u32 = 0;
pub const BUILTIN_FRAG_COORD: u32 = 15;
pub const BUILTIN_WORKGROUP_ID: u32 = 26;
pub const BUILTIN_LOCAL_INVOCATION_ID: u32 = 27;
pub const BUILTIN_GLOBAL_INVOCATION_ID: u32 = 28;
pub const BUILTIN_VERTEX_INDEX: u32 = 42;
pub const MEMORY_ACCESS_ALIGNED: u32 = 0x2;

pub const SCOPE_DEVICE: u32 = 1;
pub const SCOPE_WORKGROUP: u32 = 2;
pub const SCOPE_SUBGROUP: u32 = 3;
pub const MEM_SEM_NONE: u32 = 0;
pub const MEM_SEM_ACQUIRE_RELEASE: u32 = 0x8;
pub const MEM_SEM_WORKGROUP_MEMORY: u32 = 0x100;

// GLSL.std.450 instruction numbers
pub const GLSL_TRUNC: u32 = 3;
pub const GLSL_FABS: u32 = 4;
pub const GLSL_FLOOR: u32 = 8;
pub const GLSL_CEIL: u32 = 9;
pub const GLSL_FRACT: u32 = 10;
pub const GLSL_SIN: u32 = 13;
pub const GLSL_COS: u32 = 14;
pub const GLSL_EXP2: u32 = 29;
pub const GLSL_LOG2: u32 = 30;
pub const GLSL_SQRT: u32 = 31;
pub const GLSL_INVERSE_SQRT: u32 = 32;
pub const GLSL_FMIN: u32 = 37;
pub const GLSL_UMIN: u32 = 38;
pub const GLSL_SMIN: u32 = 39;
pub const GLSL_FMAX: u32 = 40;
pub const GLSL_UMAX: u32 = 41;
pub const GLSL_SMAX: u32 = 42;
pub const GLSL_FCLAMP: u32 = 43;
pub const GLSL_FMA: u32 = 50;
pub const GLSL_PACK_HALF2X16: u32 = 58;
pub const GLSL_UNPACK_HALF2X16: u32 = 62;

pub type Id = u32;

pub struct ModuleBuilder {
    next_id: Id,
    capabilities: Vec<u32>,
    caps_seen: std::collections::HashSet<u32>,
    ext_inst_imports: Vec<u32>,
    ext_seen: HashMap<String, Id>,
    memory_model: Vec<u32>,
    entry_points: Vec<u32>,
    execution_modes: Vec<u32>,
    annotations: Vec<u32>,
    types_consts_globals: Vec<u32>,
    functions: Vec<u32>,
    fn_entry_offset: Option<usize>,
    fn_vars: Vec<u32>,
    const_u32: HashMap<u32, Id>,
    const_u64: HashMap<u64, Id>,
}

impl Default for ModuleBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleBuilder {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            capabilities: Vec::new(),
            caps_seen: std::collections::HashSet::new(),
            ext_inst_imports: Vec::new(),
            ext_seen: HashMap::new(),
            memory_model: Vec::new(),
            entry_points: Vec::new(),
            execution_modes: Vec::new(),
            annotations: Vec::new(),
            types_consts_globals: Vec::new(),
            functions: Vec::new(),
            fn_entry_offset: None,
            fn_vars: Vec::new(),
            const_u32: HashMap::new(),
            const_u64: HashMap::new(),
        }
    }

    pub fn alloc_id(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn capability(&mut self, cap: u32) {
        if self.caps_seen.insert(cap) {
            emit(&mut self.capabilities, OP_CAPABILITY, &[cap]);
        }
    }

    pub fn ext_inst_import(&mut self, name: &str) -> Id {
        if let Some(&id) = self.ext_seen.get(name) {
            return id;
        }
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(1 + str_words(name).len());
        ops.push(id);
        ops.extend_from_slice(&str_words(name));
        emit(&mut self.ext_inst_imports, OP_EXT_INST_IMPORT, &ops);
        self.ext_seen.insert(name.to_owned(), id);
        id
    }

    pub fn memory_model(&mut self, addressing: u32, memory: u32) {
        emit(&mut self.memory_model, OP_MEMORY_MODEL, &[addressing, memory]);
    }

    pub fn entry_point(&mut self, exec_model: u32, func: Id, name: &str, interfaces: &[Id]) {
        let words = str_words(name);
        let mut ops = Vec::with_capacity(2 + words.len() + interfaces.len());
        ops.push(exec_model);
        ops.push(func);
        ops.extend_from_slice(&words);
        ops.extend_from_slice(interfaces);
        emit(&mut self.entry_points, OP_ENTRY_POINT, &ops);
    }

    pub fn execution_mode_local_size(&mut self, func: Id, x: u32, y: u32, z: u32) {
        emit(
            &mut self.execution_modes,
            OP_EXECUTION_MODE,
            &[func, EXEC_MODE_LOCAL_SIZE, x, y, z],
        );
    }

    pub fn execution_mode_origin_upper_left(&mut self, func: Id) {
        emit(
            &mut self.execution_modes,
            OP_EXECUTION_MODE,
            &[func, EXEC_MODE_ORIGIN_UPPER_LEFT],
        );
    }

    pub fn decorate(&mut self, target: Id, decoration: u32, extra: &[u32]) {
        let mut ops = Vec::with_capacity(2 + extra.len());
        ops.push(target);
        ops.push(decoration);
        ops.extend_from_slice(extra);
        emit(&mut self.annotations, OP_DECORATE, &ops);
    }

    pub fn member_decorate(&mut self, struct_ty: Id, member: u32, decoration: u32, extra: &[u32]) {
        let mut ops = Vec::with_capacity(3 + extra.len());
        ops.push(struct_ty);
        ops.push(member);
        ops.push(decoration);
        ops.extend_from_slice(extra);
        emit(&mut self.annotations, OP_MEMBER_DECORATE, &ops);
    }

    pub fn type_void(&mut self) -> Id {
        let id = self.alloc_id();
        emit(&mut self.types_consts_globals, OP_TYPE_VOID, &[id]);
        id
    }

    pub fn type_bool(&mut self) -> Id {
        let id = self.alloc_id();
        emit(&mut self.types_consts_globals, OP_TYPE_BOOL, &[id]);
        id
    }

    pub fn type_int(&mut self, width: u32, signedness: u32) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_INT,
            &[id, width, signedness],
        );
        id
    }

    pub fn type_float(&mut self, width: u32) -> Id {
        let id = self.alloc_id();
        emit(&mut self.types_consts_globals, OP_TYPE_FLOAT, &[id, width]);
        id
    }

    pub fn type_vector(&mut self, component: Id, count: u32) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_VECTOR,
            &[id, component, count],
        );
        id
    }

    pub fn type_image(
        &mut self,
        sampled_ty: Id,
        dim: u32,
        depth: u32,
        arrayed: u32,
        ms: u32,
        sampled: u32,
        format: u32,
    ) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_IMAGE,
            &[id, sampled_ty, dim, depth, arrayed, ms, sampled, format],
        );
        id
    }

    pub fn type_sampler(&mut self) -> Id {
        let id = self.alloc_id();
        emit(&mut self.types_consts_globals, OP_TYPE_SAMPLER, &[id]);
        id
    }

    pub fn type_sampled_image(&mut self, image_ty: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_SAMPLED_IMAGE,
            &[id, image_ty],
        );
        id
    }

    pub fn type_array(&mut self, elem_ty: Id, length_const: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_ARRAY,
            &[id, elem_ty, length_const],
        );
        id
    }

    pub fn type_runtime_array(&mut self, elem_ty: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_RUNTIME_ARRAY,
            &[id, elem_ty],
        );
        id
    }

    pub fn type_struct(&mut self, members: &[Id]) -> Id {
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(1 + members.len());
        ops.push(id);
        ops.extend_from_slice(members);
        emit(&mut self.types_consts_globals, OP_TYPE_STRUCT, &ops);
        id
    }

    pub fn type_pointer(&mut self, storage_class: u32, pointee: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_TYPE_POINTER,
            &[id, storage_class, pointee],
        );
        id
    }

    pub fn type_function(&mut self, return_ty: Id, params: &[Id]) -> Id {
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(2 + params.len());
        ops.push(id);
        ops.push(return_ty);
        ops.extend_from_slice(params);
        emit(&mut self.types_consts_globals, OP_TYPE_FUNCTION, &ops);
        id
    }

    pub fn const_bool(&mut self, bool_ty: Id, val: bool) -> Id {
        let id = self.alloc_id();
        let op = if val { OP_CONSTANT_TRUE } else { OP_CONSTANT_FALSE };
        emit(&mut self.types_consts_globals, op, &[bool_ty, id]);
        id
    }

    pub fn const_u32(&mut self, u32_ty: Id, val: u32) -> Id {
        if let Some(&id) = self.const_u32.get(&val) {
            return id;
        }
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_CONSTANT,
            &[u32_ty, id, val],
        );
        self.const_u32.insert(val, id);
        id
    }

    pub fn const_f32(&mut self, f32_ty: Id, val: f32) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_CONSTANT,
            &[f32_ty, id, val.to_bits()],
        );
        id
    }

    pub fn const_u64(&mut self, u64_ty: Id, val: u64) -> Id {
        if let Some(&id) = self.const_u64.get(&val) {
            return id;
        }
        let id = self.alloc_id();
        let lo = val as u32;
        let hi = (val >> 32) as u32;
        emit(
            &mut self.types_consts_globals,
            OP_CONSTANT,
            &[u64_ty, id, lo, hi],
        );
        self.const_u64.insert(val, id);
        id
    }

    pub fn global_variable(&mut self, ptr_ty: Id, storage_class: u32) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.types_consts_globals,
            OP_VARIABLE,
            &[ptr_ty, id, storage_class],
        );
        id
    }

    pub fn begin_function(&mut self, ret_ty: Id, fn_ty: Id) -> Id {
        let fn_id = self.alloc_id();
        emit(&mut self.functions, OP_FUNCTION, &[ret_ty, fn_id, 0, fn_ty]);
        let label_id = self.alloc_id();
        emit(&mut self.functions, OP_LABEL, &[label_id]);
        self.fn_entry_offset = Some(self.functions.len());
        self.fn_vars.clear();
        fn_id
    }

    pub fn function_variable(&mut self, ptr_ty: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.fn_vars, OP_VARIABLE, &[ptr_ty, id, STORAGE_FUNCTION]);
        id
    }

    pub fn function_variable_init(&mut self, ptr_ty: Id, initializer: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.fn_vars,
            OP_VARIABLE,
            &[ptr_ty, id, STORAGE_FUNCTION, initializer],
        );
        id
    }

    pub fn end_function(&mut self) {
        emit(&mut self.functions, OP_RETURN, &[]);
        emit(&mut self.functions, OP_FUNCTION_END, &[]);
        if let Some(at) = self.fn_entry_offset.take()
            && !self.fn_vars.is_empty()
        {
            self.functions.splice(at..at, self.fn_vars.drain(..));
        }
    }

    pub fn access_chain(&mut self, ptr_ty: Id, base: Id, indices: &[Id]) -> Id {
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(3 + indices.len());
        ops.push(ptr_ty);
        ops.push(id);
        ops.push(base);
        ops.extend_from_slice(indices);
        emit(&mut self.functions, OP_ACCESS_CHAIN, &ops);
        id
    }

    pub fn load(&mut self, ty: Id, ptr: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_LOAD, &[ty, id, ptr]);
        id
    }

    pub fn load_aligned(&mut self, ty: Id, ptr: Id, align: u32) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_LOAD,
            &[ty, id, ptr, MEMORY_ACCESS_ALIGNED, align],
        );
        id
    }

    pub fn store(&mut self, ptr: Id, obj: Id) {
        emit(&mut self.functions, OP_STORE, &[ptr, obj]);
    }

    pub fn store_aligned(&mut self, ptr: Id, obj: Id, align: u32) {
        emit(
            &mut self.functions,
            OP_STORE,
            &[ptr, obj, MEMORY_ACCESS_ALIGNED, align],
        );
    }

    pub fn composite_construct(&mut self, ty: Id, constituents: &[Id]) -> Id {
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(2 + constituents.len());
        ops.push(ty);
        ops.push(id);
        ops.extend_from_slice(constituents);
        emit(&mut self.functions, OP_COMPOSITE_CONSTRUCT, &ops);
        id
    }

    pub fn vector_shuffle(&mut self, ty: Id, v1: Id, v2: Id, comps: &[u32]) -> Id {
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(4 + comps.len());
        ops.push(ty);
        ops.push(id);
        ops.push(v1);
        ops.push(v2);
        ops.extend_from_slice(comps);
        emit(&mut self.functions, OP_VECTOR_SHUFFLE, &ops);
        id
    }

    pub fn composite_extract(&mut self, ty: Id, composite: Id, index: u32) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_COMPOSITE_EXTRACT,
            &[ty, id, composite, index],
        );
        id
    }

    pub fn ext_inst(&mut self, ty: Id, set: Id, instruction: u32, operands: &[Id]) -> Id {
        let id = self.alloc_id();
        let mut ops = Vec::with_capacity(4 + operands.len());
        ops.push(ty);
        ops.push(id);
        ops.push(set);
        ops.push(instruction);
        ops.extend_from_slice(operands);
        emit(&mut self.functions, OP_EXT_INST, &ops);
        id
    }

    /// Emits `OpExtInst "RADV.bvh64" 1` (`nir_bvh64_intersect_ray_amd` in patched Mesa RADV):
    /// `desc` (`uvec4`), `node_ptr` (`uvec2`), `tmax` (`f32`), `origin` (`vec3`), `dir` (`vec3`), `inv_dir` (`vec3`).
    #[allow(clippy::too_many_arguments)]
    pub fn ext_inst_radv_bvh64(
        &mut self,
        ext_set: Id,
        ty_v4u32: Id,
        desc_v4u32: Id,
        node_ptr_v2u32: Id,
        tmax_f32: Id,
        origin_v3f32: Id,
        dir_v3f32: Id,
        inv_dir_v3f32: Id,
    ) -> Id {
        self.ext_inst(
            ty_v4u32,
            ext_set,
            1,
            &[
                desc_v4u32,
                node_ptr_v2u32,
                tmax_f32,
                origin_v3f32,
                dir_v3f32,
                inv_dir_v3f32,
            ],
        )
    }

    pub fn select(&mut self, ty: Id, cond: Id, obj1: Id, obj2: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_SELECT, &[ty, id, cond, obj1, obj2]);
        id
    }

    pub fn cmp(&mut self, op: CmpOp, bool_ty: Id, a: Id, b: Id) -> Id {
        let opcode = match op {
            CmpOp::IEq => OP_I_EQUAL,
            CmpOp::INe => OP_I_NOT_EQUAL,
            CmpOp::ULt => OP_U_LESS_THAN,
            CmpOp::ULe => OP_U_LESS_THAN_EQUAL,
            CmpOp::UGt => OP_U_GREATER_THAN,
            CmpOp::UGe => OP_U_GREATER_THAN_EQUAL,
            CmpOp::SLt => OP_S_LESS_THAN,
            CmpOp::SLe => OP_S_LESS_THAN_EQUAL,
            CmpOp::SGt => OP_S_GREATER_THAN,
            CmpOp::SGe => OP_S_GREATER_THAN_EQUAL,
            CmpOp::FEq => OP_F_ORD_EQUAL,
            CmpOp::FNe => OP_F_ORD_NOT_EQUAL,
            CmpOp::FLt => OP_F_ORD_LESS_THAN,
            CmpOp::FLe => OP_F_ORD_LESS_THAN_EQUAL,
            CmpOp::FGt => OP_F_ORD_GREATER_THAN,
            CmpOp::FGe => OP_F_ORD_GREATER_THAN_EQUAL,
        };
        let id = self.alloc_id();
        emit(&mut self.functions, opcode, &[bool_ty, id, a, b]);
        id
    }

    pub fn logical_not(&mut self, bool_ty: Id, a: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_LOGICAL_NOT, &[bool_ty, id, a]);
        id
    }

    pub fn logical_and(&mut self, bool_ty: Id, a: Id, b: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_LOGICAL_AND, &[bool_ty, id, a, b]);
        id
    }

    pub fn logical_or(&mut self, bool_ty: Id, a: Id, b: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_LOGICAL_OR, &[bool_ty, id, a, b]);
        id
    }

    pub fn control_barrier(&mut self, exec_scope: Id, mem_scope: Id, semantics: Id) {
        emit(
            &mut self.functions,
            OP_CONTROL_BARRIER,
            &[exec_scope, mem_scope, semantics],
        );
    }

    pub fn atomic_rmw(
        &mut self,
        op: AtomicOp,
        ty: Id,
        ptr: Id,
        scope: Id,
        semantics: Id,
        val: Id,
    ) -> Id {
        let opcode = match op {
            AtomicOp::Exchange => OP_ATOMIC_EXCHANGE,
            AtomicOp::IAdd => OP_ATOMIC_I_ADD,
            AtomicOp::ISub => OP_ATOMIC_I_SUB,
            AtomicOp::SMin => OP_ATOMIC_S_MIN,
            AtomicOp::UMin => OP_ATOMIC_U_MIN,
            AtomicOp::SMax => OP_ATOMIC_S_MAX,
            AtomicOp::UMax => OP_ATOMIC_U_MAX,
            AtomicOp::And => OP_ATOMIC_AND,
            AtomicOp::Or => OP_ATOMIC_OR,
            AtomicOp::Xor => OP_ATOMIC_XOR,
        };
        let id = self.alloc_id();
        emit(&mut self.functions, opcode, &[ty, id, ptr, scope, semantics, val]);
        id
    }

    pub fn bitfield_u_extract(&mut self, ty: Id, base: Id, offset: Id, count: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_BIT_FIELD_U_EXTRACT,
            &[ty, id, base, offset, count],
        );
        id
    }

    pub fn bitfield_s_extract(&mut self, ty: Id, base: Id, offset: Id, count: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_BIT_FIELD_S_EXTRACT,
            &[ty, id, base, offset, count],
        );
        id
    }

    pub fn bitfield_insert(&mut self, ty: Id, base: Id, insert: Id, offset: Id, count: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_BIT_FIELD_INSERT,
            &[ty, id, base, insert, offset, count],
        );
        id
    }

    pub fn group_broadcast_first(&mut self, ty: Id, scope: Id, val: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_GROUP_NON_UNIFORM_BROADCAST_FIRST,
            &[ty, id, scope, val],
        );
        id
    }

    pub fn sampled_image(&mut self, sampled_image_ty: Id, image: Id, sampler: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_SAMPLED_IMAGE,
            &[sampled_image_ty, id, image, sampler],
        );
        id
    }

    pub fn image_sample_implicit_lod(&mut self, result_ty: Id, sampled_image: Id, coord: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_IMAGE_SAMPLE_IMPLICIT_LOD,
            &[result_ty, id, sampled_image, coord],
        );
        id
    }

    pub fn image_sample_explicit_lod(
        &mut self,
        result_ty: Id,
        sampled_image: Id,
        coord: Id,
        lod: Id,
    ) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_IMAGE_SAMPLE_EXPLICIT_LOD,
            &[result_ty, id, sampled_image, coord, IMAGE_OPERANDS_LOD_MASK, lod],
        );
        id
    }

    pub fn image_fetch(&mut self, result_ty: Id, image: Id, coord: Id, lod: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_IMAGE_FETCH,
            &[result_ty, id, image, coord, IMAGE_OPERANDS_LOD_MASK, lod],
        );
        id
    }

    pub fn kill(&mut self) {
        emit(&mut self.functions, OP_KILL, &[]);
    }

    pub fn block(&mut self, label: Id) {
        emit(&mut self.functions, OP_LABEL, &[label]);
    }

    pub fn selection_merge(&mut self, merge_block: Id, control: u32) {
        emit(&mut self.functions, OP_SELECTION_MERGE, &[merge_block, control]);
    }

    pub fn loop_merge(&mut self, merge_block: Id, continue_block: Id, control: u32) {
        emit(
            &mut self.functions,
            OP_LOOP_MERGE,
            &[merge_block, continue_block, control],
        );
    }

    pub fn branch(&mut self, target: Id) {
        emit(&mut self.functions, OP_BRANCH, &[target]);
    }

    pub fn branch_conditional(&mut self, cond: Id, true_label: Id, false_label: Id) {
        emit(
            &mut self.functions,
            OP_BRANCH_CONDITIONAL,
            &[cond, true_label, false_label],
        );
    }

    pub fn bitcast(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_BITCAST, &[ty, id, operand]);
        id
    }

    pub fn uconvert(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_U_CONVERT, &[ty, id, operand]);
        id
    }

    pub fn sconvert(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_S_CONVERT, &[ty, id, operand]);
        id
    }

    pub fn convert_u_to_f(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_CONVERT_U_TO_F, &[ty, id, operand]);
        id
    }

    pub fn convert_s_to_f(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_CONVERT_S_TO_F, &[ty, id, operand]);
        id
    }

    pub fn convert_f_to_u(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_CONVERT_F_TO_U, &[ty, id, operand]);
        id
    }

    pub fn convert_f_to_s(&mut self, ty: Id, operand: Id) -> Id {
        let id = self.alloc_id();
        emit(&mut self.functions, OP_CONVERT_F_TO_S, &[ty, id, operand]);
        id
    }

    pub fn convert_u_to_ptr(&mut self, ptr_ty: Id, int_val: Id) -> Id {
        let id = self.alloc_id();
        emit(
            &mut self.functions,
            OP_CONVERT_U_TO_PTR,
            &[ptr_ty, id, int_val],
        );
        id
    }

    pub fn unop(&mut self, op: UnOp, ty: Id, a: Id) -> Id {
        let opcode = match op {
            UnOp::FNeg => OP_F_NEGATE,
            UnOp::BitNot => OP_BITWISE_NOT,
        };
        let id = self.alloc_id();
        emit(&mut self.functions, opcode, &[ty, id, a]);
        id
    }

    pub fn binop(&mut self, op: BinOp, ty: Id, a: Id, b: Id) -> Id {
        let opcode = match op {
            BinOp::IAdd => OP_I_ADD,
            BinOp::ISub => OP_I_SUB,
            BinOp::IMul => OP_I_MUL,
            BinOp::FAdd => OP_F_ADD,
            BinOp::FSub => OP_F_SUB,
            BinOp::FMul => OP_F_MUL,
            BinOp::FDiv => OP_F_DIV,
            BinOp::Shl => OP_SHIFT_LEFT_LOGICAL,
            BinOp::LShr => OP_SHIFT_RIGHT_LOGICAL,
            BinOp::AShr => OP_SHIFT_RIGHT_ARITHMETIC,
            BinOp::And => OP_BITWISE_AND,
            BinOp::Or => OP_BITWISE_OR,
            BinOp::Xor => OP_BITWISE_XOR,
        };
        let id = self.alloc_id();
        emit(&mut self.functions, opcode, &[ty, id, a, b]);
        id
    }

    pub fn finish(self) -> Vec<u32> {
        let mut out = Vec::with_capacity(
            5 + self.capabilities.len()
                + self.ext_inst_imports.len()
                + self.memory_model.len()
                + self.entry_points.len()
                + self.execution_modes.len()
                + self.annotations.len()
                + self.types_consts_globals.len()
                + self.functions.len(),
        );
        out.extend_from_slice(&[
            SPIRV_MAGIC,
            SPIRV_VERSION_1_6,
            GENERATOR_ID,
            self.next_id,
            0,
        ]);
        out.extend_from_slice(&self.capabilities);
        out.extend_from_slice(&self.ext_inst_imports);
        out.extend_from_slice(&self.memory_model);
        out.extend_from_slice(&self.entry_points);
        out.extend_from_slice(&self.execution_modes);
        out.extend_from_slice(&self.annotations);
        out.extend_from_slice(&self.types_consts_globals);
        out.extend_from_slice(&self.functions);
        out
    }
}

#[derive(Clone, Copy)]
pub enum UnOp {
    FNeg,
    BitNot,
}

#[derive(Clone, Copy)]
pub enum BinOp {
    IAdd,
    ISub,
    IMul,
    FAdd,
    FSub,
    FMul,
    FDiv,
    Shl,
    LShr,
    AShr,
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy)]
pub enum CmpOp {
    IEq,
    INe,
    ULt,
    ULe,
    UGt,
    UGe,
    SLt,
    SLe,
    SGt,
    SGe,
    FEq,
    FNe,
    FLt,
    FLe,
    FGt,
    FGe,
}

#[derive(Clone, Copy)]
pub enum AtomicOp {
    Exchange,
    IAdd,
    ISub,
    SMin,
    UMin,
    SMax,
    UMax,
    And,
    Or,
    Xor,
}

fn emit(out: &mut Vec<u32>, opcode: u16, operands: &[u32]) {
    let word_count = (1 + operands.len()) as u32;
    out.push((word_count << 16) | u32::from(opcode));
    out.extend_from_slice(operands);
}

fn str_words(s: &str) -> Vec<u32> {
    let bytes = s.as_bytes();
    let total = bytes.len() + 1;
    let word_count = total.div_ceil(4);
    let mut words = vec![0u32; word_count];
    for (i, &b) in bytes.iter().enumerate() {
        words[i / 4] |= u32::from(b) << (8 * (i % 4));
    }
    words
}
