//! The final inputs are either shadows held by this list, decoded slices
//! held by the same list, or its transform upload. Keep their exact extents
//! alongside the descriptors. A matching VA in an unrelated slab, pool or
//! neighboring piece cannot make a bad range safe.
use super::{InputCopy, Job, PERFORM_UPDATE, component, vertex_bytes};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_RT_BUILD_GUARD", "check final BLAS geometry ranges")
}

const VERTEX: usize = 0;
const INDEX: usize = 1;
const TRANSFORM: usize = 2;
const NAMES: [&str; 3] = ["vertex", "index", "transform"];

#[derive(Clone, Copy, Default, Debug)]
struct Region {
    start: u64,
    len: u64,
    name: &'static str,
}

impl Region {
    fn slice((base, width): (u64, u64), at: u64, len: u64, name: &'static str) -> Self {
        let start = base.checked_add(at).unwrap_or(0);
        Self { start, len: len.min(width.saturating_sub(at)), name }
    }

    fn contains(self, address: u64, bytes: u64) -> bool {
        self.start != 0 && self.start.checked_add(self.len).is_some()
            && address.checked_sub(self.start).and_then(|offset| offset.checked_add(bytes))
                .is_some_and(|end| end <= self.len)
    }

    fn distance(self, address: u64) -> u64 {
        self.start.saturating_sub(address).max(address.saturating_sub(self.start).saturating_sub(self.len.saturating_sub(1)))
    }
}

#[derive(Clone, Copy, Default)]
struct Origin {
    piece: Option<u64>,
    refused: bool,
}

#[derive(Default)]
pub(super) struct Bounds {
    fields: [Region; 3],
    origins: [Origin; 2],
}

impl Bounds {
    pub(super) fn new(desc: &D3D12_RAYTRACING_GEOMETRY_DESC, copies: &mut [InputCopy]) -> Self {
        // SAFETY: geometry() emits triangles only. It resolves the vertex
        // copy first when present, then the index copy if indexed.
        let t = unsafe { desc.Anonymous.Triangles };
        let mut out = Self::default();
        let mut copies = copies.iter_mut();
        for (field, present) in [(VERTEX, t.VertexCount != 0), (INDEX, t.IndexFormat != DXGI_FORMAT_UNKNOWN)] {
            if !present {
                continue;
            }
            let Some((copy, at, _, pin)) = copies.next() else { continue };
            let (start, len) = copy.span();
            let extent = (copy.gpu(start), len.min(copy.host_shape().0));
            if copy.pieces_buffer() {
                if let Some((piece, bytes, id, refused)) = crate::pieces::build_piece(*at, copy, pin) {
                    out.origins[field] = Origin { piece: Some(id), refused };
                    if let Some(offset) = piece.checked_sub(start) {
                        out.fields[field] = Region::slice(extent, offset, bytes, "piece");
                    }
                }
            } else {
                out.fields[field] = Region::slice(extent, 0, len, "title copy");
            }
        }
        out
    }

    pub(super) fn transform(&mut self, gpu: u64, width: u64, at: u64) {
        self.fields[TRANSFORM] = Region::slice((gpu, width), at, 48, "transform upload");
    }

    pub(super) fn decoded(&mut self, vertex: bool, extent: (u64, u64), at: u64, bytes: u64) {
        let (field, name) = if vertex { (VERTEX, "decoded vertices") } else { (INDEX, "decoded indices") };
        self.fields[field] = Region::slice(extent, at, bytes, name);
    }
}

fn vertex_len(count: u32, stride: u64, format: u32) -> Option<u64> {
    if count == 0 {
        return Some(0);
    }
    component(format)?;
    u64::from(count - 1).checked_mul(stride)?.checked_add(vertex_bytes(format))
}

fn requests(t: &D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC) -> [(u64, Option<u64>); 3] {
    let vb = t.VertexBuffer;
    let vertex = if t.VertexCount == 0 && t.IndexCount != 0 {
        None
    } else {
        vertex_len(t.VertexCount, vb.StrideInBytes, t.VertexFormat.0 as u32)
    };
    let indices = match t.IndexFormat {
        DXGI_FORMAT_R16_UINT => Some(u64::from(t.IndexCount) * 2),
        DXGI_FORMAT_R32_UINT => Some(u64::from(t.IndexCount) * 4),
        DXGI_FORMAT_UNKNOWN if t.IndexCount == 0 => Some(0),
        _ => None,
    };
    [
        (vb.StartAddress, vertex),
        (t.IndexBuffer, indices),
        (t.Transform3x4, Some(if t.Transform3x4 == 0 { 0 } else { 48 })),
    ]
}

static DETAILS: AtomicU64 = AtomicU64::new(0);
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
static LAST: AtomicU64 = AtomicU64::new(0);

fn nearest(map: &BTreeMap<u64, Region>, address: u64) -> Option<Region> {
    map.range(..=address).next_back().into_iter().chain(map.range(address..).next())
        .map(|(_, r)| *r).min_by_key(|r| r.distance(address))
}

pub(super) fn validate(jobs: &mut [Job]) {
    // Only diagnostics need an address index. The normal path uses the
    // allocation captured at resolution, with O(1) checks per field.
    let ranges = OnceLock::<BTreeMap<u64, Region>>::new();
    let mut invalid = Vec::new();
    let mut counts = [0u64; 5];
    for (j, job) in jobs.iter().enumerate().filter(|(_, job)| !job.top) {
        counts[3] += job.geometries.len() as u64;
        for (g, desc) in job.geometries.iter().enumerate() {
            // SAFETY: only triangle descriptors survive geometry().
            let t = unsafe { desc.Anonymous.Triangles };
            let bounds = &job.bounds[g];
            let mut bad = false;
            for (field, (address, bytes)) in requests(&t).into_iter().enumerate() {
                let expected = bounds.fields[field];
                let missing_transform = field == TRANSFORM && address == 0 && expected.len != 0;
                if !missing_transform && bytes.is_some_and(|n| n == 0 || expected.contains(address, n)) {
                    continue;
                }
                bad = true;
                counts[field] += 1;
                if DETAILS.fetch_add(1, Relaxed) >= 50 {
                    continue;
                }
                let all = ranges.get_or_init(|| jobs.iter().flat_map(|j| &j.bounds)
                    .flat_map(|b| b.fields).filter(|r| r.len != 0 && r.start != 0)
                    .map(|r| (r.start, r)).collect());
                let closest = nearest(all, address);
                let outside = closest.zip(bytes).map(|(r, n)| {
                    let overlap = u128::from(address).saturating_add(u128::from(n))
                        .min(u128::from(r.start) + u128::from(r.len))
                        .saturating_sub(u128::from(address.max(r.start)));
                    n - overlap as u64
                });
                let [v, i] = bounds.origins;
                let triangles = (if t.IndexFormat == DXGI_FORMAT_UNKNOWN { t.VertexCount } else { t.IndexCount }) / 3;
                tracing::warn!(
                    dest = format_args!("{:#x}", job.dest), geometry = g, field = NAMES[field],
                    address = format_args!("{address:#x}"), requested = ?bytes,
                    nearest = closest.map_or("none", |r| r.name),
                    base = format_args!("{:#x}", closest.map_or(0, |r| r.start)),
                    allocation = closest.map_or(0, |r| r.len), outside_bytes = ?outside,
                    distance = ?closest.map(|r| r.distance(address)), ?expected,
                    vertex_piece = ?v.piece, index_piece = ?i.piece,
                    vertex_pin_refused = v.refused, index_pin_refused = i.refused,
                    triangles, stride = t.VertexBuffer.StrideInBytes, vertex_format = t.VertexFormat.0,
                    index_format = t.IndexFormat.0, "host ray tracing: invalid BLAS geometry (LARP_RT_BUILD_GUARD)"
                );
            }
            if bad {
                invalid.push((j, g));
            }
        }
    }
    counts[4] = invalid.len() as u64;
    for (j, g) in invalid {
        let job = &mut jobs[j];
        // Keep the slot and flags. Empty, non-indexed triangles reference
        // no address. A changed layout must not update or clone another BLAS.
        job.geometries[g].Anonymous.Triangles = D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
            VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
            VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: 0, StrideInBytes: 12 },
            ..Default::default()
        };
        job.flags &= !PERFORM_UPDATE;
        job.reuse_key = None;
    }
    for (total, n) in COUNTS.iter().zip(counts) {
        if n != 0 {
            total.fetch_add(n, Relaxed);
        }
    }
}

pub(super) fn report() {
    if !enabled() {
        return;
    }
    let now = crate::host::now_us();
    let last = LAST.load(Relaxed);
    if now.saturating_sub(last) < 30_000_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let [vertex, index, transform, checked, degenerate] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(checked, degenerate, vertex, index, transform,
        "host ray tracing: BLAS geometry ranges since last report (LARP_RT_BUILD_GUARD)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_vertex_needs_only_its_format_bytes() {
        assert_eq!(vertex_len(3, 32, 6), Some(76));
        assert_eq!(vertex_len(1, u64::MAX, 34), Some(4));
        assert_eq!(vertex_len(0, 0, 0), Some(0));
        assert_eq!(vertex_len(2, u64::MAX, 6), None);
        assert_eq!(vertex_len(3, u64::MAX, 6), None);
        assert_eq!(vertex_len(1, 4, 999), None);
    }

    #[test]
    fn adjacent_allocations_cannot_cover_one_request() {
        let left = Region::slice((1024, 512), 0, 256, "a");
        let right = Region::slice((1024, 512), 256, 256, "b");
        assert!(left.contains(1204, 76));
        assert!(!left.contains(1205, 76));
        assert!(!right.contains(1205, 76));
        assert!(!right.contains(u64::MAX - 2, 48));
        assert!(!Region::slice((u64::MAX - 8, 64), 0, 64, "overflow").contains(u64::MAX - 8, 48));
        let map = BTreeMap::from([(left.start, left), (right.start, right)]);
        assert_eq!(nearest(&map, 1280).unwrap().name, "b");
        assert_eq!(nearest(&map, 1536).unwrap().distance(1536), 1);
    }

    #[test]
    fn final_ranges_preserve_slots_and_disable_update() {
        let header = [1u64, 0, 0];
        let mut job = super::super::job(0, header.as_ptr() as u64, true, &mut Vec::new()).unwrap();
        job.flags |= PERFORM_UPDATE;
        for i in 0..5 {
            let mut b = Bounds::default();
            b.decoded(true, (1024, 512), 0, 76);
            b.decoded(false, (1024, 512), 256, 6);
            b.transform(2048, 96, 48);
            let mut g = D3D12_RAYTRACING_GEOMETRY_DESC::default();
            g.Anonymous.Triangles = D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                VertexCount: 3,
                VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                    StartAddress: 1024 + if i == 1 { 4 } else { 0 },
                    StrideInBytes: 32,
                },
                IndexCount: 3,
                IndexFormat: if i == 2 { DXGI_FORMAT_R32_UINT } else { DXGI_FORMAT_R16_UINT },
                IndexBuffer: 1280,
                Transform3x4: if i == 3 { 2112 } else { 2096 },
            };
            job.geometries.push(g);
            job.bounds.push(b);
        }
        validate(std::slice::from_mut(&mut job));
        let counts: Vec<_> = job.geometries.iter().map(|g| {
            // SAFETY: every slot in this test is a triangle geometry.
            unsafe { g.Anonymous.Triangles.VertexCount }
        }).collect();
        assert_eq!(counts, [3, 0, 0, 0, 3]);
        assert_eq!(job.flags & PERFORM_UPDATE, 0);
    }
}
