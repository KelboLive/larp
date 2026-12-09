//! The shader a startup probe runs to check the conversion-free f16
//! narrowing on the host device.
//!
//! It is the smallest console compute program whose translation uses
//! [`super::lower::Lower::f16_bits`] with `rtz = false`: one thread, the input
//! in the first root constant (`s0`, copied to `v1`), `v_cvt_f16_f32 v0, v1`,
//! and `v0` stored to the raw UAV in the table (`s[8:11]`). The probe runs it
//! once per input and compares the low half to
//! [`super::lower::f16_bits_rne_model`], which the shader tests already hold
//! to the bit path.
//!
//! This is deliberately built through the same IR, structure, resource and
//! lowering stages as a translated title program, so the probe runs the
//! emitted DXIL rather than a hand-written lookalike.

use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};
use std::collections::BTreeSet;

use super::{HostShader, lower};

const S_ENDPGM: u32 = 0xBF81_0000;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0` (soffset = null).
const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), 125 << 25]
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 = SGPR, 256..511 = VGPR).
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// MUBUF `buffer_store_dword vdata, off, s[srsrc:srsrc+3], 0 offset:byte_off`.
const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

const fn sgpr(n: u8) -> u16 {
    n as u16
}

const fn vgpr(n: u8) -> u16 {
    256 + n as u16
}

/// The probe's shader: one thread, `v_cvt_f16_f32 v0, v1`, store `v0`.
///
/// The layout is the one [`build`] gives every such program: four dwords of
/// root constants in `s0..s3` (copied to `v1..v4`) and the descriptor of a raw
/// buffer in user data `s4`, loaded to `s[8:11]`.
pub fn shader() -> Result<HostShader, String> {
    build(&[vop1(0x0A, 0, vgpr(1))])
}

/// The inputs the probe runs: f16 centres and their ties for every 257th half,
/// both signs, plus the special values at the edges of the normal, denormal,
/// infinity and NaN ranges.
pub fn cases() -> Vec<u32> {
    let mut all = BTreeSet::new();
    let mut add = |x: u32| {
        all.insert(x);
        all.insert(x | 0x8000_0000);
    };
    for x in [
        0x0000_0000,
        0x0000_0001,
        0x007F_FFFF,
        0x0080_0000,
        0x3300_0000,
        0x3380_0000,
        0x3F80_0000,
        0x3F80_0001,
        0x3F7F_FFFF,
        0x477F_E000,
        0x477F_EFFF,
        0x477F_F000,
        0x4780_0000,
        0x7F7F_FFFF,
        0x7F80_0000,
        0x7F80_0001,
        0x7FA0_2000,
        0x7FC0_0000,
        0x7FFF_FFFF,
    ] {
        add(x);
        add(x.wrapping_sub(1));
        add(x.wrapping_add(1));
    }
    for h in (0u32..0x7C00).step_by(257).chain([0x3FF, 0x400, 0x7BFF]) {
        // The f32 value of half h, and the tie above it, as the GPU test uses.
        let v = if h < 0x400 {
            (h as f32 * 2f32.powi(-24)).to_bits()
        } else {
            (h & 0x3FF | 0x400) << 13 & 0x7F_FFFF | ((h >> 10) + 112) << 23
        };
        let tie = ((f32::from_bits(v) as f64 + 2f64.powi(((h >> 10).max(1) as i32) - 25)) as f32)
            .to_bits();
        for x in [v, tie] {
            add(x);
            add(x.wrapping_sub(1));
            add(x.wrapping_add(1));
        }
    }
    all.into_iter().collect()
}

fn build(body: &[u32]) -> Result<HostShader, String> {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    for i in 0..4u8 {
        words.push(vop1(0x001, i + 1, sgpr(i)));
    }
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 8, 0));
    words.push(S_ENDPGM);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).map_err(|e| e.to_string())?;
    let st = structure::structure(&p).map_err(|e| e.to_string())?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))
        .map_err(|e| e.to_string())?;
    let io = io::raise(&p, &native).map_err(|e| e.to_string())?;
    let l = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .map_err(|e| e.to_string())?;
    Ok(HostShader {
        stage: HwStage::Cs,
        dxil: l.dxil,
        user_data: l.user_data,
        static_samplers: Vec::new(),
        samplers: l.samplers,
        root_cbvs: l.root_cbvs,
        root_srvs: l.root_srvs,
        root_uavs: l.root_uavs,
        root_indexed_views: res.root_indexed_views.clone(),
        half_views: l.half_views,
        half_accesses: l.half_accesses,
        lds_meetings: l.lds_meetings,
        constant_reads: l.constant_reads,
        slot_views: l.slot_views,
    })
}
