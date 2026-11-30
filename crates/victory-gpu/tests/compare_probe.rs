//! What the PC's own adapter gives a compute shader that samples a 16-bit
//! depth array with a comparison sampler (skipped without an adapter or the
//! Windows SDK's dxc).
//!
//! The title's lamp-shadow generators compare each pixel's distance from a
//! lamp with the lamp's shadow map this way: a three-slice array of 16-bit
//! depth picked from the heap by index, an immediate sampler (clamped, "less
//! or equal", linear in every direction: the console's words 0x3092,
//! 0x00C00000, 0x18500000), `SampleCmpLevelZero`. In the game the masks they
//! write hold the map's filtered depth, the reference ignored (2026-11-30:
//! 98 % of the lit pixels nothing blocks, exactly; still so with the sampler
//! declared of the comparison type, run R4-cmpfix). Asked the same outside
//! the game, with code from the reference compiler, the card compares: in
//! each way the sampler and the texture can be given, on depth cleared or
//! drawn, and when the same handle is also sampled plainly, as the
//! generators do for their search of what blocks. So none of these is what
//! differs in the game; these tests keep that settled.
#![cfg(windows)]

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

/// Eight references across the range; for each, the six ways.
const PROBE: &str = r#"
#define CLAMP "addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP"
#define RS "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | SAMPLER_HEAP_DIRECTLY_INDEXED), " \
    "RootConstants(num32BitConstants=4, b0), " \
    "StaticSampler(s0, filter=FILTER_COMPARISON_MIN_MAG_MIP_LINEAR, comparisonFunc=COMPARISON_LESS_EQUAL, maxLOD=12, " CLAMP "), " \
    "StaticSampler(s1, filter=FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT, comparisonFunc=COMPARISON_LESS_EQUAL, " CLAMP ")"
cbuffer K : register(b0) { uint depth_at; uint colour_at; uint out_at; float step; };
SamplerComparisonState every : register(s0);
SamplerComparisonState no_mips : register(s1);
[RootSignature(RS)] [numthreads(1, 1, 1)]
void cs() {
    // (Four channels, as the translation declares every texture.)
    Texture2DArray<float4> depth = ResourceDescriptorHeap[depth_at];
    Texture2DArray<float4> colour = ResourceDescriptorHeap[colour_at];
    RWByteAddressBuffer o = ResourceDescriptorHeap[out_at];
    SamplerComparisonState heap_every = SamplerDescriptorHeap[0];
    SamplerComparisonState heap_no_mips = SamplerDescriptorHeap[1];
    for (uint i = 0; i < 8; i++) {
        float reference = i * step + 0.01;
        float3 at = float3(0.5, 0.5, 1);
        o.Store(4 * (i * 8 + 0), asuint(depth.SampleCmpLevelZero(every, at, reference)));
        o.Store(4 * (i * 8 + 1), asuint(depth.SampleCmpLevelZero(no_mips, at, reference)));
        o.Store(4 * (i * 8 + 2), asuint(depth.SampleCmpLevelZero(heap_every, at, reference)));
        o.Store(4 * (i * 8 + 3), asuint(depth.SampleCmpLevelZero(heap_no_mips, at, reference)));
        o.Store(4 * (i * 8 + 4), asuint(colour.SampleCmpLevelZero(every, at, reference)));
        o.Store(4 * (i * 8 + 5), asuint(colour.SampleCmpLevelZero(no_mips, at, reference)));
        o.Store(4 * (i * 8 + 6), asuint(reference));
        o.Store(4 * (i * 8 + 7), asuint(depth.Load(int4(1, 1, 1, 0)).x));
    }
}
"#;

/// As [`PROBE`], and the depth array is also read plainly, through the same
/// handle: in the fourth place its plain sample, in the fifth and sixth the
/// comparisons of a second handle of the same slot.
const MIXED: &str = r#"
#define CLAMP "addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP"
#define RS "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | SAMPLER_HEAP_DIRECTLY_INDEXED), "     "RootConstants(num32BitConstants=4, b0), "     "StaticSampler(s0, filter=FILTER_COMPARISON_MIN_MAG_MIP_LINEAR, comparisonFunc=COMPARISON_LESS_EQUAL, maxLOD=12, " CLAMP "), "     "StaticSampler(s1, filter=FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT, comparisonFunc=COMPARISON_LESS_EQUAL, " CLAMP "), "     "StaticSampler(s2, filter=FILTER_MIN_MAG_MIP_LINEAR, maxLOD=12, " CLAMP ")"
cbuffer K : register(b0) { uint depth_at; uint colour_at; uint out_at; float step; };
SamplerComparisonState every : register(s0);
SamplerComparisonState no_mips : register(s1);
SamplerState plain : register(s2);
[RootSignature(RS)] [numthreads(1, 1, 1)]
void cs() {
    Texture2DArray<float4> depth = ResourceDescriptorHeap[depth_at];
    Texture2DArray<float4> again = ResourceDescriptorHeap[depth_at + colour_at - 1];
    RWByteAddressBuffer o = ResourceDescriptorHeap[out_at];
    SamplerComparisonState heap_every = SamplerDescriptorHeap[0];
    for (uint i = 0; i < 8; i++) {
        float reference = i * step + 0.01;
        float3 at = float3(0.5, 0.5, 1);
        o.Store(4 * (i * 8 + 0), asuint(depth.SampleCmpLevelZero(every, at, reference)));
        o.Store(4 * (i * 8 + 1), asuint(depth.SampleCmpLevelZero(no_mips, at, reference)));
        o.Store(4 * (i * 8 + 2), asuint(depth.SampleCmpLevelZero(heap_every, at, reference)));
        o.Store(4 * (i * 8 + 3), asuint(depth.SampleLevel(plain, at, 0).x));
        o.Store(4 * (i * 8 + 4), asuint(again.SampleCmpLevelZero(every, at, reference)));
        o.Store(4 * (i * 8 + 5), asuint(again.SampleCmpLevelZero(no_mips, at, reference)));
        o.Store(4 * (i * 8 + 6), asuint(reference));
        o.Store(4 * (i * 8 + 7), asuint(depth.Load(int4(1, 1, 1, 0)).x));
    }
}
"#;

/// Compiles with the Windows SDK's dxc, if there is one.
fn dxc(source: &str, entry: &str, target: &str) -> Option<Vec<u8>> {
    let kits = std::fs::read_dir("C:/Program Files (x86)/Windows Kits/10/bin").ok()?;
    let exe = kits
        .flatten()
        .map(|e| e.path().join("x64/dxc.exe"))
        .filter(|p| p.exists())
        .max()?;
    let dir = tempfile::tempdir().ok()?;
    let (from, to) = (dir.path().join("a.hlsl"), dir.path().join("a.dxil"));
    std::fs::write(&from, source).ok()?;
    let out = std::process::Command::new(exe)
        .args(["-T", target, "-E", entry, "-Fo"])
        .arg(&to)
        .arg(&from)
        .output()
        .ok()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::read(to).ok()
}

fn moved(
    res: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer never released.
                pResource: unsafe { std::mem::transmute_copy(res) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
        ..Default::default()
    }
}

/// What the probe read back: for each of the eight references, the six
/// samples, the reference and the depth the texture holds.
fn probe(device: &ID3D12Device, stored: f32, source: &str) -> Option<Vec<[f32; 8]>> {
    let cs = dxc(source, "cs", "cs_6_6")?;
    let one = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    let array = |format, flags| D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 4,
        Height: 4,
        DepthOrArraySize: 3,
        MipLevels: 1,
        Format: format,
        SampleDesc: one,
        Flags: flags,
        ..Default::default()
    };
    let buffer = |flags| D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 256,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: one,
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let make = |heap: D3D12_HEAP_TYPE, desc: &D3D12_RESOURCE_DESC, state| {
        let mut made: Option<ID3D12Resource> = None;
        let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        // SAFETY: plain creation.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made)
                .unwrap();
        }
        made.unwrap()
    };
    let heap = |kind, count, visible| -> ID3D12DescriptorHeap {
        // SAFETY: plain creation.
        unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: count,
                    Flags: if visible {
                        D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE
                    } else {
                        D3D12_DESCRIPTOR_HEAP_FLAG_NONE
                    },
                    NodeMask: 0,
                })
                .unwrap()
        }
    };
    // SAFETY: D3D12 calls with descriptions that outlive them; every
    // resource lives until the fence says the card is done.
    unsafe {
        let depth = make(
            D3D12_HEAP_TYPE_DEFAULT,
            &array(DXGI_FORMAT_R16_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL),
            D3D12_RESOURCE_STATE_DEPTH_WRITE,
        );
        let colour = make(
            D3D12_HEAP_TYPE_DEFAULT,
            &array(DXGI_FORMAT_R16_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET),
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        let out = make(
            D3D12_HEAP_TYPE_DEFAULT,
            &buffer(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        let back = make(D3D12_HEAP_TYPE_READBACK, &buffer(D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COPY_DEST);
        let dsvs = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1, false);
        let rtvs = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, false);
        let views = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 3, true);
        let samplers = heap(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 2, true);
        let dsv = dsvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateDepthStencilView(
            &depth,
            Some(&D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: DXGI_FORMAT_D16_UNORM,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2DARRAY,
                Flags: D3D12_DSV_FLAG_NONE,
                Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_DSV { MipSlice: 0, FirstArraySlice: 0, ArraySize: 3 },
                },
            }),
            dsv,
        );
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&colour, None, rtv);
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let slot = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: views.GetCPUDescriptorHandleForHeapStart().ptr + i * step,
        };
        let shown = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R16_UNORM,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
            Shader4ComponentMapping: 5768,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    FirstArraySlice: 0,
                    ArraySize: 3,
                    PlaneSlice: 0,
                    ResourceMinLODClamp: 0.0,
                },
            },
        };
        device.CreateShaderResourceView(&depth, Some(&shown), slot(0));
        device.CreateShaderResourceView(&colour, Some(&shown), slot(1));
        device.CreateUnorderedAccessView(
            &out,
            None::<&ID3D12Resource>,
            Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: 64,
                        StructureByteStride: 0,
                        CounterOffsetInBytes: 0,
                        Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    },
                },
            }),
            slot(2),
        );
        let sampler_step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) as usize;
        for (i, filter) in [D3D12_FILTER_COMPARISON_MIN_MAG_MIP_LINEAR, D3D12_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT]
            .into_iter()
            .enumerate()
        {
            device.CreateSampler(
                &D3D12_SAMPLER_DESC {
                    Filter: filter,
                    AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                    AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                    AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D12_COMPARISON_FUNC_LESS_EQUAL,
                    MaxLOD: 12.0,
                    ..Default::default()
                },
                D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: samplers.GetCPUDescriptorHandleForHeapStart().ptr + i * sampler_step,
                },
            );
        }
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &cs).unwrap();
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: cs.as_ptr().cast(), BytecodeLength: cs.len() },
                ..Default::default()
            })
            .unwrap();
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        list.ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, stored, 0, None);
        list.ClearRenderTargetView(rtv, &[stored, 0.0, 0.0, 0.0], None);
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        list.ResourceBarrier(&[
            moved(&depth, D3D12_RESOURCE_STATE_DEPTH_WRITE, read),
            moved(&colour, D3D12_RESOURCE_STATE_RENDER_TARGET, read),
        ]);
        list.SetDescriptorHeaps(&[Some(views.clone()), Some(samplers.clone())]);
        list.SetComputeRootSignature(&root);
        list.SetPipelineState(&pso);
        let constants = [0u32, 1, 2, 0.125f32.to_bits()];
        list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
        list.Dispatch(1, 1, 1);
        list.ResourceBarrier(&[moved(&out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyResource(&back, &out);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        WaitForSingleObject(event, INFINITE);
        device.GetDeviceRemovedReason().unwrap();
        let mut data = std::ptr::null_mut();
        back.Map(0, None, Some(&mut data)).unwrap();
        let words = std::slice::from_raw_parts(data.cast::<u32>(), 64);
        let rows = words
            .chunks_exact(8)
            .map(|row| std::array::from_fn(|i| f32::from_bits(row[i])))
            .collect();
        back.Unmap(0, None);
        Some(rows)
    }
}

#[test]
fn the_card_compares_a_16_bit_depth_array() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain creation on the default adapter.
    if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        eprintln!("no adapter: skipped");
        return;
    }
    let device = device.unwrap();
    let stored = 0.5;
    let Some(rows) = probe(&device, stored, PROBE) else {
        eprintln!("no dxc: skipped");
        return;
    };
    const WAYS: [&str; 6] = [
        "depth array, immediate sampler linear in every direction",
        "depth array, immediate sampler without mips",
        "depth array, heap sampler linear in every direction",
        "depth array, heap sampler without mips",
        "colour array, immediate sampler linear in every direction",
        "colour array, immediate sampler without mips",
    ];
    for row in &rows {
        eprintln!("reference {:.3} (stored {:.3}): {:?}", row[6], row[7], &row[..6]);
    }
    for (way, name) in WAYS.iter().enumerate() {
        for row in &rows {
            let want = if row[6] <= stored { 1.0 } else { 0.0 };
            assert_eq!(row[way], want, "{name}: reference {} against {stored}", row[6]);
        }
    }
}

/// Depth drawn by triangles (as the title's shadow draws do), not cleared: a
/// ramp across each slice. Then, at each texel's centre, the depth there, a
/// comparison with a reference above it (fails: 0), one below it (passes: 1)
/// and one equal to it.
const RAMP: &str = r#"
#define RS ""
[RootSignature(RS)]
float4 vs(uint i : SV_VertexID) : SV_Position {
    float2 c = float2(float(i & 1) * 4.0 - 1.0, float(i >> 1) * 4.0 - 1.0);
    // 0.3 at the left edge, 0.7 at the right, the same in every row.
    return float4(c, 0.3 + 0.2 * (c.x + 1.0), 1.0);
}
"#;

const RAMP_PROBE: &str = r#"
#define RS "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), RootConstants(num32BitConstants=4, b0), " \
    "StaticSampler(s0, filter=FILTER_COMPARISON_MIN_MAG_MIP_LINEAR, comparisonFunc=COMPARISON_LESS_EQUAL, maxLOD=12, " \
    "addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"
cbuffer K : register(b0) { uint depth_at; uint out_at; float margin; uint pad; };
SamplerComparisonState cmp : register(s0);
[RootSignature(RS)] [numthreads(64, 1, 1)]
void cs(uint3 d : SV_DispatchThreadID) {
    Texture2DArray<float4> depth = ResourceDescriptorHeap[depth_at];
    RWByteAddressBuffer o = ResourceDescriptorHeap[out_at];
    float stored = depth.Load(int4(d.x, 32, 1, 0)).x;
    float3 at = float3((d.x + 0.5) / 64.0, 32.5 / 64.0, 1);
    o.Store(16 * d.x + 0, asuint(stored));
    o.Store(16 * d.x + 4, asuint(depth.SampleCmpLevelZero(cmp, at, stored + margin).x));
    o.Store(16 * d.x + 8, asuint(depth.SampleCmpLevelZero(cmp, at, stored - margin).x));
    o.Store(16 * d.x + 12, asuint(depth.SampleCmpLevelZero(cmp, at, stored).x));
}
"#;

/// For each texel of a row of slice 1 of a 64x64x3 depth array drawn as a
/// ramp: the depth, and the comparisons above, below and at it.
fn drawn(device: &ID3D12Device, margin: f32) -> Option<Vec<[f32; 4]>> {
    let (vs, cs) = (dxc(RAMP, "vs", "vs_6_6")?, dxc(RAMP_PROBE, "cs", "cs_6_6")?);
    let one = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    let make = |heap: D3D12_HEAP_TYPE, desc: &D3D12_RESOURCE_DESC, state, clear: Option<&D3D12_CLEAR_VALUE>| {
        let mut made: Option<ID3D12Resource> = None;
        let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        // SAFETY: plain creation.
        unsafe {
            device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, clear.map(std::ptr::from_ref), &mut made)
                .unwrap();
        }
        made.unwrap()
    };
    let buffer = |flags| D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 1024,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: one,
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let heap = |kind, count, visible| -> ID3D12DescriptorHeap {
        // SAFETY: plain creation.
        unsafe {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: count,
                    Flags: if visible { D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE } else { D3D12_DESCRIPTOR_HEAP_FLAG_NONE },
                    NodeMask: 0,
                })
                .unwrap()
        }
    };
    // SAFETY: D3D12 calls with descriptions that outlive them; every resource
    // lives until the fence says the card is done.
    unsafe {
        let depth = make(
            D3D12_HEAP_TYPE_DEFAULT,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 64,
                Height: 64,
                DepthOrArraySize: 3,
                MipLevels: 1,
                Format: DXGI_FORMAT_R16_TYPELESS,
                SampleDesc: one,
                Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_DEPTH_WRITE,
            Some(&D3D12_CLEAR_VALUE {
                Format: DXGI_FORMAT_D16_UNORM,
                Anonymous: D3D12_CLEAR_VALUE_0 { DepthStencil: D3D12_DEPTH_STENCIL_VALUE { Depth: 1.0, Stencil: 0 } },
            }),
        );
        let out = make(
            D3D12_HEAP_TYPE_DEFAULT,
            &buffer(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            None,
        );
        let back = make(D3D12_HEAP_TYPE_READBACK, &buffer(D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COPY_DEST, None);
        let dsvs = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 3, false);
        let views = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 2, true);
        let dsv_step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV) as usize;
        let dsv = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: dsvs.GetCPUDescriptorHandleForHeapStart().ptr + i * dsv_step };
        for slice in 0..3u32 {
            device.CreateDepthStencilView(
                &depth,
                Some(&D3D12_DEPTH_STENCIL_VIEW_DESC {
                    Format: DXGI_FORMAT_D16_UNORM,
                    ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2DARRAY,
                    Flags: D3D12_DSV_FLAG_NONE,
                    Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                        Texture2DArray: D3D12_TEX2D_ARRAY_DSV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 },
                    },
                }),
                dsv(slice as usize),
            );
        }
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let slot = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: views.GetCPUDescriptorHandleForHeapStart().ptr + i * step };
        device.CreateShaderResourceView(
            &depth,
            Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R16_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
                Shader4ComponentMapping: 5768,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: 3, ..Default::default() },
                },
            }),
            slot(0),
        );
        device.CreateUnorderedAccessView(
            &out,
            None::<&ID3D12Resource>,
            Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { NumElements: 256, Flags: D3D12_BUFFER_UAV_FLAG_RAW, ..Default::default() },
                },
            }),
            slot(1),
        );
        let draw_root: ID3D12RootSignature = device.CreateRootSignature(0, &vs).unwrap();
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&draw_root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D12_COMPARISON_FUNC_LESS_EQUAL,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            DSVFormat: DXGI_FORMAT_D16_UNORM,
            SampleDesc: one,
            ..Default::default()
        };
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 0;
        let draw: ID3D12PipelineState = device.CreateGraphicsPipelineState(&desc).unwrap();
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &cs).unwrap();
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: cs.as_ptr().cast(), BytecodeLength: cs.len() },
                ..Default::default()
            })
            .unwrap();
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        list.SetGraphicsRootSignature(&draw_root);
        list.SetPipelineState(&draw);
        list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list.RSSetViewports(&[D3D12_VIEWPORT { Width: 64.0, Height: 64.0, MaxDepth: 1.0, ..Default::default() }]);
        list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: 64, bottom: 64 }]);
        for slice in 0..3 {
            list.ClearDepthStencilView(dsv(slice), D3D12_CLEAR_FLAG_DEPTH, 1.0, 0, None);
            list.OMSetRenderTargets(0, None, false, Some(&dsv(slice)));
            list.DrawInstanced(3, 1, 0, 0);
        }
        list.ResourceBarrier(&[moved(&depth, D3D12_RESOURCE_STATE_DEPTH_WRITE, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)]);
        list.SetDescriptorHeaps(&[Some(views.clone())]);
        list.SetComputeRootSignature(&root);
        list.SetPipelineState(&pso);
        let constants = [0u32, 1, margin.to_bits(), 0];
        list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
        list.Dispatch(1, 1, 1);
        list.ResourceBarrier(&[moved(&out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyResource(&back, &out);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        WaitForSingleObject(event, INFINITE);
        device.GetDeviceRemovedReason().unwrap();
        let mut data = std::ptr::null_mut();
        back.Map(0, None, Some(&mut data)).unwrap();
        let words = std::slice::from_raw_parts(data.cast::<u32>(), 256);
        let rows = words.chunks_exact(4).map(|r| std::array::from_fn(|i| f32::from_bits(r[i]))).collect();
        back.Unmap(0, None);
        Some(rows)
    }
}

#[test]
fn drawn_depth_compares_too() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain creation on the default adapter.
    if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        eprintln!("no adapter: skipped");
        return;
    }
    let device = device.unwrap();
    let Some(rows) = drawn(&device, 0.02) else {
        eprintln!("no dxc: skipped");
        return;
    };
    for (x, row) in rows.iter().enumerate().step_by(9) {
        eprintln!("texel {x:2}: depth {:.4}  above {}  below {}  at {}", row[0], row[1], row[2], row[3]);
    }
    for (x, row) in rows.iter().enumerate() {
        assert!(row[0] > 0.29 && row[0] < 0.71, "texel {x}: the ramp was not drawn ({})", row[0]);
        assert_eq!(row[1], 0.0, "texel {x}: a reference above the depth {} passed ({})", row[0], row[1]);
        assert_eq!(row[2], 1.0, "texel {x}: a reference below the depth {} failed ({})", row[0], row[2]);
    }
}

/// The generators read the shadow map plainly too, through the handle they
/// compare with (their search of what blocks the lamp).
#[test]
fn a_handle_sampled_plainly_too_still_compares() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain creation on the default adapter.
    if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        eprintln!("no adapter: skipped");
        return;
    }
    let stored = 0.5;
    let Some(rows) = probe(&device.unwrap(), stored, MIXED) else {
        eprintln!("no dxc: skipped");
        return;
    };
    for row in &rows {
        eprintln!("reference {:.3} (stored {:.3}): {:?}", row[6], row[7], &row[..6]);
        let want = if row[6] <= stored { 1.0 } else { 0.0 };
        for way in [0, 1, 2, 4, 5] {
            assert_eq!(row[way], want, "comparison {way}: reference {} against {stored}", row[6]);
        }
        assert!((row[3] - stored).abs() < 1e-4, "the plain sample is the depth: {}", row[3]);
    }
}
