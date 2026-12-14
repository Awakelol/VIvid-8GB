//! Finite float3 inputs for BLAS builds and updates. Counter storage is a
//! CPU-mapped UAV like the layer's post-build sizes, read only at retirement.
use super::{HostList, Job, Pass, PostBuild, RootShape, transition, uav_barrier};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_RT_SKIN_CHECK").is_ok_and(|v| super::says_off(&v)))
}

pub(super) const ROOT: RootShape = RootShape { constants: 5, srvs: 1, uavs: 2 };
pub(super) const SHADER: &str = r"
cbuffer C : register(b0) {
    uint vertices; uint stride; uint bias; uint out_stride; uint counter;
};
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
RWByteAddressBuffer counts : register(u1);
[numthreads(64, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint i = tid.x;
    if (i >= vertices) return;
    uint3 bits = src.Load3(bias + i * stride);
    // Unsigned IEEE magnitudes include all infinities and NaN payloads.
    uint3 magnitude = bits & 0x7fffffffu;
    if (any(magnitude > 0x501502f9u)) {
        // Count once. X NaN wins, then Y/Z NaN (even if X is infinite).
        uint bucket = magnitude.x > 0x7f800000u ? 0u :
                      any(magnitude.yz > 0x7f800000u) ? 4u : 8u;
        bits = uint3(0, 0, 0);
        uint previous;
        counts.InterlockedAdd(counter + bucket, 1u, previous);
    }
    dst.Store3(i * out_stride, bits);
}
";

pub(super) struct Geometry {
    pub index: usize,
    pub source: u64,
    pub stride: u64,
    pub vertices: u32,
    pub owned: bool,
}

impl Geometry {
    fn bytes(&self) -> u64 {
        // A broadcast or overlapping source still needs distinct output positions.
        u64::from(self.vertices - 1) * self.stride.max(12) + 12
    }

    pub(super) fn allocation(&self) -> u64 {
        self.bytes().next_multiple_of(256)
    }
}

const LINES: usize = 64;
#[derive(Default)]
struct Frames {
    completed: u64,
    lines: usize,
    last_sample: u64,
}

impl Frames {
    fn reserve(&mut self, now: u64, requested: usize) -> (u64, usize) {
        let frame = self.completed + 1;
        if self.lines == 0 {
            if frame > 10 && now.saturating_sub(self.last_sample) < 30_000_000 {
                return (frame, 0);
            }
            self.last_sample = now;
        }
        let take = requested.min(LINES - self.lines);
        self.lines += take;
        (frame, take)
    }
}

fn frames() -> std::sync::MutexGuard<'static, Frames> {
    static STATE: Mutex<Frames> = Mutex::new(Frames { completed: 0, lines: 0, last_sample: 0 });
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn reset() {
    *frames() = Frames::default();
}

// Submission order, including TLAS updates that reuse an existing view.
pub(super) fn next_frame() {
    let mut state = frames();
    state.completed += 1;
    state.lines = 0;
}

#[derive(Clone, Copy)]
struct Row {
    dest: u64,
    geometry: usize,
    vertices: u32,
    owned: bool,
}

type Counts = [u32; 3];
const COUNTER_BYTES: u32 = std::mem::size_of::<Counts>() as u32;

struct Report {
    frame: u64,
    rows: Vec<Row>,
    counters: Arc<PostBuild>,
}

impl Drop for Report {
    fn drop(&mut self) {
        for (i, row) in self.rows.iter().enumerate() {
            // SAFETY: retire waits for GPU completion. The mapping is held
            // by counters and contains three dwords per geometry.
            let [nan_x, nan_other, inf_or_huge] = unsafe { self.counters.data.cast::<Counts>().add(i).read_volatile() };
            let replaced = nan_x + nan_other + inf_or_huge;
            tracing::info!(
                frame = self.frame, dest = format_args!("{:#x}", row.dest),
                geometry = row.geometry, vertices = row.vertices, replaced, owned = row.owned, nan_x, nan_other, inf_or_huge,
                "host ray tracing: SKIN_CHECK"
            );
        }
    }
}

fn counters(l: &HostList, count: usize) -> Option<Arc<PostBuild>> {
    let bytes = (count as u64 * u64::from(COUNTER_BYTES)).next_multiple_of(16);
    let (resource, data) = super::host()?.shared_scratch(crate::hostmem::Pool::RayTracing, bytes)?;
    crate::host::name(&resource, || "host ray tracing: skin replacement counts".into());
    let (upload, offset, _, zero) = l.scratch_view(bytes)?;
    // SAFETY: the upload and mapped UAV each span bytes. Clear on the GPU
    // for every execution of this list, including repeat submissions.
    unsafe {
        std::ptr::write_bytes(zero, 0, bytes as usize);
        l.list.ResourceBarrier(&[transition(&resource, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
        l.list.CopyBufferRegion(&resource, 0, &upload.to_owned(), offset, bytes);
        l.list.ResourceBarrier(&[
            transition(&resource, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            uav_barrier(),
        ]);
    }
    l.keep(&resource);
    Some(Arc::new(PostBuild { resource, data }))
}

pub(super) fn record(
    pass: &Pass, l: &HostList, jobs: &mut Vec<Job>, base: u64, at: &mut u64, extent: Option<(u64, u64)>,
) {
    let count = jobs.iter().map(|j| j.skin.len()).sum::<usize>();
    if count == 0 {
        return;
    }
    let Some(counters) = counters(l, count) else {
        tracing::warn!(count, "host ray tracing: no skin counters, skipping affected builds");
        jobs.retain(|j| {
            if j.skin.is_empty() {
                return true;
            }
            super::map().as_mut().and_then(|m| super::gone(m, j.dest));
            false
        });
        return;
    };
    pass.bind(l);
    let mut rows = Vec::with_capacity(count.min(LINES));
    let mut counter = 0u32;
    // SAFETY: live CPU-visible UAV, retained by the deferred list step below.
    let gpu = unsafe { counters.resource.GetGPUVirtualAddress() };
    for job in jobs {
        for g in &job.skin {
            let output = base + *at;
            let stride = g.stride.max(12);
            // Root addresses stay aligned. Split before either a dispatch
            // dimension or the shader's 32-bit byte offsets can overflow.
            // describe() masks the stride to 15 bits, so a group always fits.
            let chunk = (super::MOST_GROUPS * 64).min(((u32::MAX - 16) / stride as u32) & !63);
            let mut first = 0u64;
            while first < u64::from(g.vertices) {
                let n = (g.vertices - first as u32).min(chunk);
                let src = g.source + first * g.stride;
                let constants = [n, g.stride as u32, (src & 15) as u32, stride as u32, counter];
                // SAFETY: the list holds the original input and decoded buffer.
                // Each chunk writes only its own vertices and its geometry's counters.
                unsafe {
                    l.list.SetComputeRoot32BitConstants(0, 5, constants.as_ptr().cast(), 0);
                    l.list.SetComputeRootShaderResourceView(1, src & !15);
                    l.list.SetComputeRootUnorderedAccessView(2, output + first * stride);
                    l.list.SetComputeRootUnorderedAccessView(3, gpu);
                    l.list.Dispatch(n.div_ceil(64), 1, 1);
                }
                first += u64::from(n);
            }
            // SAFETY: only float3 triangles enter this pass.
            let t = unsafe { &mut job.geometries[g.index].Anonymous.Triangles };
            t.VertexBuffer.StartAddress = output;
            t.VertexBuffer.StrideInBytes = stride;
            if let Some(extent) = extent {
                job.bounds[g.index].decoded(true, extent, *at, g.bytes());
            }
            if rows.len() < LINES {
                rows.push(Row { dest: job.dest, geometry: g.index, vertices: g.vertices, owned: g.owned });
            }
            *at += g.allocation();
            counter += COUNTER_BYTES;
        }
    }
    // SAFETY: complete the counter writes. The normal decoded buffer barrier
    // separately orders the positions before TRIANGLES and the DXR builder.
    unsafe {
        l.list.ResourceBarrier(&[transition(&counters.resource, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)]);
    }
    l.defer_host(move || {
        let (frame, take) = frames().reserve(crate::host::now_us(), rows.len());
        if take != 0 {
            crate::host::retire(Report { frame, rows: rows[..take].to_vec(), counters: counters.clone() });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_budget_follows_top_level_batches() {
        reset();
        for frame in 1..=10 {
            assert_eq!(frames().reserve(frame, 22), (frame, 22));
            assert_eq!(frames().reserve(frame, 60), (frame, 42));
            assert_eq!(frames().reserve(frame, 1), (frame, 0));
            next_frame();
        }
        assert_eq!(frames().reserve(30_000_009, 1), (11, 0));
        assert_eq!(frames().reserve(30_000_010, 22), (11, 22));
        next_frame();
        assert_eq!(frames().reserve(30_000_011, 1), (12, 0));
        reset();
        assert_eq!(frames().reserve(30_000_012, 22), (1, 22));
        reset();
    }

    #[test]
    fn decoded_range_covers_the_last_position() {
        let mut g = Geometry { index: 0, source: 4, stride: 32, vertices: 9, owned: true };
        assert_eq!(g.bytes(), 268);
        assert_eq!(g.allocation(), 512);
        g.stride = 0;
        assert_eq!(g.bytes(), 108);
        assert_eq!(g.allocation(), 256);
    }
}
