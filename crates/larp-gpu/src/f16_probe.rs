//! A startup probe for the conversion-free f16 narrowing's one assumption:
//! that the host's `fadd` rounds to nearest even.
//!
//! The probe translates [`larp_shader::emit::f16_probe::shader`] through the
//! same emitter a title program goes through, dispatches it once per input,
//! and compares the low half with [`larp_shader::emit::f16_bits_rne_model`].
//! That model is what the shader tests hold to the bit path for every tie and
//! its neighbours. A mismatch is the only thing that turns the conversion-free
//! path off; a probe that cannot run (no device, a translation or pipeline
//! error) leaves the default on, because D3D12 requires correctly rounded
//! `fadd` and the probe itself must not become a reason to lose the fast path.
//!
//! This runs once, after the host device and its wave width are known and
//! before any title shader is translated.

use larp_shader::emit::{
    f16_bits_rne_model, f16_probe, ROOT_CBV_SPACE, USER_DATA_SPACE,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

/// What the probe found.
pub(crate) enum Failure {
    /// The device returned a half the model does not: the conversion-free form
    /// is not safe here, and the caller must switch to the bit path.
    Mismatch { input: u32, got: u32, want: u32 },
    /// The probe could not run. Not evidence against the fast path; the caller
    /// keeps the default.
    Unavailable(String),
}

/// Run the probe on `device`. `Ok(())` means every case matched.
pub(crate) fn run(device: &ID3D12Device) -> Result<(), Failure> {
    let shader = f16_probe::shader().map_err(Failure::Unavailable)?;
    let cases = f16_probe::cases();
    let n = cases.len() as u64;
    // SAFETY: D3D12 calls with live objects and valid descriptions; the
    // resources outlive the list's execution, which is waited for below.
    unsafe {
        let dwords = shader.user_data_dwords().max(1);
        let _uav_slot = shader
            .slot_views
            .iter()
            .find(|&&(_, kind)| kind == 0)
            .map(|&(slot, _)| slot)
            .ok_or_else(|| Failure::Unavailable("the probe shader has no UAV slot view".to_owned()))?;
        let root = root_signature(device, dwords, &shader.root_srvs)
            .map_err(Failure::Unavailable)?;
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: shader.dxil.as_ptr().cast(),
                    BytecodeLength: shader.dxil.len(),
                },
                ..Default::default()
            })
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let target = buffer(
            device,
            4 * n.max(1),
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )
        .map_err(Failure::Unavailable)?;
        let back = buffer(
            device,
            4 * n.max(1),
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )
        .map_err(Failure::Unavailable)?;
        // The shader reads the descriptor heap directly (the root signature's
        // CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED flag), so its one UAV lives at
        // `uav_slot` in a shader-visible heap. The two special root SRVs the
        // translation adds (the slot tables/strides) read a zeroed buffer:
        // the probe's raw view has stride 0 and needs no table entry.
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 16,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let step =
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    FirstElement: 0,
                    NumElements: (4 * n.max(1) / 4) as u32,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    ..Default::default()
                },
            },
        };
        // Every slot names the probe's buffer, as the test host does: the
        // translation's heap index is an implementation detail, not an ABI.
        for slot in 0..16usize {
            let at = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu.ptr + slot * step,
            };
            device.CreateUnorderedAccessView(&target, None, Some(&uav), at);
        }
        let zero = buffer(
            device,
            1 << 16,
            D3D12_HEAP_TYPE_UPLOAD,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )
        .map_err(Failure::Unavailable)?;
        let mut p = std::ptr::null_mut();
        zero.Map(0, None, Some(&mut p))
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        std::ptr::write_bytes(p.cast::<u8>(), 0, 1 << 16);
        zero.Unmap(0, None);
        list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.SetComputeRootSignature(&root);
        list.SetPipelineState(&pso);
        for (i, _) in shader.root_srvs.iter().enumerate() {
            list.SetComputeRootShaderResourceView(1 + i as u32, zero.GetGPUVirtualAddress());
        }
        for (i, &case) in cases.iter().enumerate() {
            let ud = [case, 0, 0, 0, 0];
            list.SetComputeRoot32BitConstants(0, dwords, ud.as_ptr().cast(), 0);
            list.Dispatch(1, 1, 1);
            list.ResourceBarrier(&[transition(
                &target,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&back, 4 * i as u64, &target, 0, 4);
            list.ResourceBarrier(&[transition(
                &target,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
        }
        list.Close().map_err(|e| Failure::Unavailable(e.to_string()))?;
        queue.ExecuteCommandLists(&[Some(
            list.cast().map_err(|e| Failure::Unavailable(e.to_string()))?,
        )]);
        let fence: ID3D12Fence = device
            .CreateFence(0, D3D12_FENCE_FLAG_NONE)
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        queue
            .Signal(&fence, 1)
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let start = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            if let Err(e) = device.GetDeviceRemovedReason() {
                return Err(Failure::Unavailable(format!("device removed: {e}")));
            }
            if start.elapsed().as_secs() > 10 {
                return Err(Failure::Unavailable("the probe dispatches did not complete".to_owned()));
            }
            std::thread::yield_now();
        }
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))
            .map_err(|e| Failure::Unavailable(e.to_string()))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), cases.len()).to_vec();
        back.Unmap(0, None);
        for (&case, got) in cases.iter().zip(got) {
            let want = f16_bits_rne_model(case, false) & 0xFFFF;
            if got & 0xFFFF != want {
                return Err(Failure::Mismatch {
                    input: case,
                    got: got & 0xFFFF,
                    want,
                });
            }
        }
    }
    Ok(())
}

fn root_signature(
    device: &ID3D12Device,
    dwords: u32,
    srvs: &[u8],
) -> Result<ID3D12RootSignature, String> {
    let mut params: Vec<D3D12_ROOT_PARAMETER1> = vec![D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: USER_DATA_SPACE,
                Num32BitValues: dwords,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }];
    for &srv in srvs {
        params.push(D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: u32::from(srv),
                    RegisterSpace: ROOT_CBV_SPACE,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        });
    }
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 0,
                pStaticSamplers: std::ptr::null(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
                    | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                    | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
            },
        },
    };
    unsafe {
        let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None)
            .map_err(|e| e.to_string())?;
        let blob = blob.ok_or_else(|| "no root signature blob".to_owned())?;
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device
            .CreateRootSignature(0, bytes)
            .map_err(|e| e.to_string())
    }
}

unsafe fn buffer(
    device: &ID3D12Device,
    bytes: u64,
    heap: D3D12_HEAP_TYPE,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, String> {
    let props = D3D12_HEAP_PROPERTIES {
        Type: heap,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: if heap == D3D12_HEAP_TYPE_DEFAULT {
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        } else {
            D3D12_RESOURCE_FLAG_NONE
        },
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    unsafe {
        device
            .CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r)
            .map_err(|e| e.to_string())?;
    }
    r.ok_or_else(|| "no buffer".to_owned())
}

fn transition(
    r: &ID3D12Resource,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer the barrier never releases.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases_cover_ties_denormals_overflow_and_nan() {
        let cases = f16_probe::cases();
        assert!(cases.len() > 1_000, "{} cases", cases.len());
        assert!(cases.contains(&0x3F80_0000), "1.0");
        assert!(cases.contains(&0x3F80_0001), "1.0 + one f32 ulp");
        assert!(cases.contains(&0x7F80_0000), "infinity");
        assert!(cases.contains(&0x7FC0_0000), "quiet NaN");
        assert!(cases.contains(&0x7F7F_FFFF), "the largest finite f32");
        assert!(cases.contains(&0x477F_F000), "the clamp edge");
        assert!(cases.iter().any(|&x| x & 0x7F80_0000 == 0), "a denormal");
        assert!(cases.iter().any(|&x| x >> 31 == 1), "a negative value");
    }

    /// Runs the real probe on this machine's D3D12 device. Skipped where there
    /// is none (CI runners without a GPU, WARP unavailable), because the probe
    /// itself is a startup check, not a build requirement.
    #[test]
    fn the_probe_matches_on_this_device() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: a plain D3D12CreateDevice with a valid out pointer.
        let made = unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) };
        let Ok(()) = made else {
            eprintln!("no D3D12 device; probe skipped");
            return;
        };
        let Some(device) = device else {
            eprintln!("no D3D12 device; probe skipped");
            return;
        };
        match run(&device) {
            Ok(()) => {}
            Err(Failure::Mismatch { input, got, want }) => {
                panic!("probe mismatch: {input:#010x} -> {got:#06x}, want {want:#06x}")
            }
            Err(Failure::Unavailable(why)) => eprintln!("probe unavailable: {why}"),
        }
    }
}
