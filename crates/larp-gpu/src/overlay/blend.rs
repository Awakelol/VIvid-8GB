use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Error, Result, s};

use super::{Picture, PresentPath};
use crate::host::{Host, transition};
use crate::hostmem::Pool;

const SOURCE: &str = r"
ByteAddressBuffer panel : register(t0);
RWTexture2D<float4> scratch : register(u0);

cbuffer Parameters : register(b0) {
    uint width;
    uint height;
    uint opacity;
    uint linear_output;
};

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;

    uint pixel = panel.Load(4 * (id.y * width + id.x));
    float3 rgb = float3(pixel & 255, (pixel >> 8) & 255, (pixel >> 16) & 255) / 255.0;
    if (linear_output != 0) {
        float3 lo = rgb / 12.92;
        float3 hi = pow((rgb + 0.055) / 1.055, 2.4);
        rgb = lerp(lo, hi, step(0.04045, rgb));
    }
    float4 paint = float4(rgb, 1.0);
    if ((pixel >> 24) != 0) {
        scratch[id.xy] = paint;
    } else if (opacity != 0) {
        scratch[id.xy] = lerp(scratch[id.xy], paint, opacity / 100.0);
    }
}
";

const CONSTANTS: u32 = 4;
const SLOTS: usize = 32;

static GIVEN_UP: OnceLock<()> = OnceLock::new();

pub(super) fn available() -> bool {
    GIVEN_UP.get().is_none()
}

fn give_up(why: impl std::fmt::Display) {
    GIVEN_UP.get_or_init(|| {
        tracing::warn!("stats panel: background blending disabled, using opaque copies ({why})");
    });
}

struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    slots: Mutex<Slots>,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    scratch: [Mutex<Option<ID3D12Resource>>; PresentPath::COUNT],
}

#[derive(Default)]
struct Slots {
    next: usize,
    used: u32,
}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| Pass::new(device).map_err(give_up).ok())
        .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> Result<Self> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [
            range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0),
            range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1),
        ];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            ..Default::default()
        };
        let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
        // SAFETY: the descriptions point to live parameters, ranges, shader code and root signature.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(Error::empty)?;
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline =
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })?;
            let views: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: (SLOTS * 2) as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?;
            Ok(Self {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                slots: Mutex::default(),
                root,
                pipeline,
                scratch: [const { Mutex::new(None) }; PresentPath::COUNT],
            })
        }
    }

    /// The panel snapshot leases its views until every list using them has finished.
    fn slot(&self) -> Option<usize> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = (0..SLOTS)
            .map(|i| (slots.next + i) % SLOTS)
            .find(|&i| slots.used & (1 << i) == 0)?;
        slots.used |= 1 << slot;
        slots.next = (slot + 1) % SLOTS;
        Some(slot)
    }

    fn scratch(
        &self,
        device: &ID3D12Device,
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
        path: PresentPath,
    ) -> Result<ID3D12Resource> {
        let mut cached = self.scratch[path as usize]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let width = u64::from(width);
        if let Some(texture) = &*cached {
            // SAFETY: a live texture.
            let desc = unsafe { texture.GetDesc() };
            if (desc.Width, desc.Height, desc.Format) == (width, height, format) {
                return Ok(texture.clone());
            }
        }
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width,
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut texture: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture, starting in the common state.
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut texture,
            )?;
        }
        let texture = texture.ok_or_else(Error::empty)?;
        crate::hostmem::committed(Pool::Overlay, &heap, &texture);
        crate::residency::set_resource(device, &texture, crate::residency::Priority::Critical);
        *cached = Some(texture.clone());
        Ok(texture)
    }
}

/// The same typed UAV must support both reading the scene and writing the panel.
fn usable(device: &ID3D12Device, format: DXGI_FORMAT) -> bool {
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
        Format: format,
        ..Default::default()
    };
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_FORMAT_SUPPORT,
            (&raw mut support).cast(),
            size_of_val(&support) as u32,
        )
    };
    let access = D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD | D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE;
    asked.is_ok()
        && support
            .Support1
            .contains(D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW)
        && support.Support2.contains(access)
}

pub(super) struct Panel {
    pass: &'static Pass,
    slot: usize,
    _upload: ID3D12Resource,
    scratch: ID3D12Resource,
    constants: [u32; CONSTANTS as usize],
}

impl Drop for Panel {
    fn drop(&mut self) {
        let mut slots = self.pass.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.used &= !(1 << self.slot);
    }
}

pub(super) fn prepare(
    host: &Host,
    format: DXGI_FORMAT,
    picture: &Picture,
    opacity: u32,
    path: PresentPath,
) -> Option<Arc<Panel>> {
    let coverage = picture.coverage.as_ref()?;
    if !available() {
        return None;
    }
    if !usable(&host.device, format) {
        give_up(format_args!(
            "format {} lacks typed UAV loads or stores",
            format.0
        ));
        return None;
    }
    let pass = pass(&host.device)?;
    let (width, height) = (picture.width, picture.height);
    let scratch = pass
        .scratch(&host.device, format, width, height, path)
        .map_err(give_up)
        .ok()?;
    let pixels = width * height;
    let Some((upload, data)) = host.upload_buffer(Pool::Upload, 4 * u64::from(pixels)) else {
        give_up("could not allocate the panel upload");
        return None;
    };
    let Some(slot) = pass.slot() else {
        give_up("all descriptor slots are in use");
        return None;
    };
    let cpu = |at| D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: pass.cpu + (2 * slot + at) * pass.step as usize,
    };
    let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                NumElements: pixels,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                ..Default::default()
            },
        },
    };
    let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_UAV {
                MipSlice: 0,
                PlaneSlice: 0,
            },
        },
    };
    // SAFETY: the mapped upload has room for four bytes per pixel, and both slots are leased to this snapshot.
    unsafe {
        let out = std::slice::from_raw_parts_mut(data.cast::<[u8; 4]>(), pixels as usize);
        for ((out, &[r, g, b]), &alpha) in out.iter_mut().zip(&picture.pixels).zip(coverage) {
            *out = [r, g, b, alpha];
        }
        host.device
            .CreateShaderResourceView(&upload, Some(&read), cpu(0));
        host.device.CreateUnorderedAccessView(
            &scratch,
            None::<&ID3D12Resource>,
            Some(&write),
            cpu(1),
        );
    }
    Some(Arc::new(Panel {
        pass,
        slot,
        _upload: upload,
        scratch,
        constants: [
            width,
            height,
            opacity,
            u32::from(format == DXGI_FORMAT_R16G16B16A16_FLOAT),
        ],
    }))
}

impl Panel {
    /// Blends the scene in the scratch texture and returns both resources to their entry states.
    pub(super) fn record(
        &self,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        back_location: &D3D12_TEXTURE_COPY_LOCATION,
        [x, y]: [u32; 2],
    ) -> bool {
        if !available() {
            return false;
        }
        let [width, height, _, _] = self.constants;
        let area = D3D12_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + width,
            bottom: y + height,
            back: 1,
        };
        let scratch = &self.scratch;
        let location = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(scratch) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        let pass = self.pass;
        let table = D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: pass.gpu + u64::from(2 * self.slot as u32 * pass.step),
        };
        // SAFETY: the list is open and the snapshot retains the resources and views until it finishes.
        unsafe {
            list.ResourceBarrier(&[
                transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
                transition(
                    scratch,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
            ]);
            list.CopyTextureRegion(&location, 0, 0, 0, back_location, Some(&area));
            list.ResourceBarrier(&[transition(
                scratch,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
            list.SetComputeRootSignature(&pass.root);
            list.SetPipelineState(&pass.pipeline);
            list.SetComputeRoot32BitConstants(0, CONSTANTS, self.constants.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, table);
            list.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            list.ResourceBarrier(&[
                transition(
                    scratch,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
                transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
            ]);
            list.CopyTextureRegion(back_location, x, y, 0, &location, None);
            list.ResourceBarrier(&[transition(
                scratch,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
        true
    }
}
