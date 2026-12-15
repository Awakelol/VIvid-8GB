//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`); with room, nothing here is used.
//!
//! **Pages or bytes.** Two members share a page where the title maps one
//! physical page under both, but they alias on the console only where their
//! bytes on that page meet: two that lie on one page at bytes apart (a
//! small one's end and the next one's start) may be in use at once. The
//! layout overlaps members that share a page; with
//! `LARP_ALIAS_SHARE_EXACT=1` (off by default until measured) only members
//! whose bytes meet on a page. Each layout says at INFO how many pairs share
//! a page, how many of them only at bytes apart, and how many of those it
//! overlaps ([`sharing`]). A blue-violet fringe at water edges on cards
//! where the pool is shared, gone with `LARP_ALIAS_SHARE=0` (larpcity issue
//! #1816), is what such an overlap would draw.
//!
//! **Most of a member.** On the host two members that overlap do so over
//! the smaller one's whole size; on the console only over the bytes they
//! share, which for a pair on one page at a member's end is 64 KiB of it.
//! The rest of the smaller one keeps the title's bytes there, and here
//! another member's. With `LARP_ALIAS_SHARE_MOST=1` (off by default) only
//! members that alias over at least half of the smaller one's bytes on the
//! console overlap ([`most_sharing`]); `report` lays out as before and says
//! what the rule would add and which pairs it would split.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap,
    ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
    /// Its bytes in the heap (what it overlaps, [`undiscarded`]).
    size: u64,
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
    /// Diagnostics: each heap's card address (0 where none could be read, [`heap_address`])
    /// and bytes, for [`near`].
    spans: Vec<(u64, u64)>,
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
const COUNTS: usize = 8;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    state().get_or_insert_with(State::default).members.insert(address, Member { object, end, desc, casts });
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap and the offset. `None`: it is made with
/// memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
    const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let range = crate::regions::pool_range_of(address)?;
    if !crate::cardmem::share_pool() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    let mut g = state();
    let s = g.as_mut()?;
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one go, and of reservations
        // the title freed: their heaps stay with what is still placed in
        // them.
        let live = crate::regions::pool_ranges();
        if crate::host::track_heap_addresses() {
            for l in s
                .layouts
                .iter()
                .filter(|l| !(l.placement == placement && live.contains(&l.range)))
            {
                note_dropped(l);
            }
        }
        s.layouts.retain(|l| l.placement == placement && live.contains(&l.range));
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        match lay_out(&s.members, range, placement) {
            Ok(layout) => s.layouts.push(layout),
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    Some((layout.heaps[place.heap].clone(), place.offset))
}

enum Why {
    Busy,
    NoHeap,
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
fn lay_out(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64) -> Result<Layout, Why> {
    let limit_overlap = alias_overlap_limit();
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    // Each page under `[from, to)`, with the bytes of it the range covers.
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..]
            .iter()
            .take_while(move |p| p.0 < to)
            .map(move |p| (p.1, in_page(p.0, from, to)))
    };
    struct One {
        address: usize,
        end: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<(usize, (u32, u32))>> = HashMap::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut any = false;
        for (page, bytes) in under(address, m.end) {
            by_page.entry(page).or_default().push((ones.len(), bytes));
            any = true;
        }
        if !any {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page
                    .values_mut()
                    .for_each(|v| v.retain(|&(i, _)| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        ones.push(One {
            address,
            end: m.end,
            desc: m.desc,
            size,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
        });
    }
    let [page_shares, byte_shares] = sharing(by_page.values(), ones.len());
    let exact = exact();
    let shares = if exact { &byte_shares } else { &page_shares };
    let most = most();
    static SHORELINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let shoreline = crate::perf_flags::env_bool(&SHORELINE, "LARP_ALIAS_SHORELINE", "keep water-edge buffers apart");
    let byte_counts = (shoreline || limit_overlap || most != Most::Off)
        .then(|| shared_bytes(by_page.values(), ones.len()));
    // From another tree (GPL-3.0), issue #215 / an upstream issue #1816.
    // Bound the host overlap so retained bytes outside the common console
    // span are less likely to be overwritten and draw outlines at water edges.
    let allowed = |i: usize, j: usize| {
        if !limit_overlap {
            return u64::MAX;
        }
        let (common, _) = byte_counts.as_ref().unwrap();
        let (a, b) = (&ones[i], &ones[j]);
        allowed_overlap(common[i][j], (a.end - a.address) as u64, a.size, (b.end - b.address) as u64, b.size)
    };
    // Largest first, each at the lowest offset (0, or the end of one
    // placed) where everything placed that it would overlap shares a page
    // with it (with `LARP_ALIAS_SHARE_EXACT`, bytes of one; with
    // `LARP_ALIAS_SHARE_MOST`, most of the smaller one's).
    let mut order: Vec<usize> = (0..ones.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
    let heaps_n = if one_heap { 1 } else { 3 };
    // The members `LARP_ALIAS_KEEP` keeps apart ([`keep`]): they overlap nothing.
    let rules = keep();
    let kept: Vec<bool> = ones
        .iter()
        .enumerate()
        .map(|(i, o)| rules.iter().any(|r| r.takes(i, o.address, &o.desc)))
        .collect();
    // Keep the guest sharing matrices intact for reporting. Both packings
    // must exclude the same incompatible pairs, including in report mode.
    let apart = shoreline.then(|| {
        let (common, own) = byte_counts.as_ref().unwrap();
        let mut apart = vec![vec![false; ones.len()]; ones.len()];
        let mut pairs = 0usize;
        for (i, a) in ones.iter().enumerate() {
            for (j, b) in ones[..i].iter().enumerate() {
                if shares[i][j]
                    && a.heap == b.heap
                    && !kept[i]
                    && !kept[j]
                    && incompatible_float_alias((&a.desc, own[i]), (&b.desc, own[j]), common[i][j])
                {
                    apart[i][j] = true;
                    apart[j][i] = true;
                    pairs += 1;
                }
            }
        }
        tracing::info!(pairs, "alias pool: water-edge pairs kept apart (LARP_ALIAS_SHORELINE)");
        apart
    });
    // Each member's offset, and per heap what is placed in it.
    let pack = |shares: &[Vec<bool>]| {
        let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
        let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
        let mut offsets = vec![0u64; ones.len()];
        for &i in &order {
            let one = &ones[i];
            let there = &mut placed[one.heap];
            let at = ends[one.heap]
                .iter()
                .map(|&end| end.next_multiple_of(one.alignment))
                .find(|&at| {
                    there
                        .iter()
                        .all(|&(from, to, j)| {
                            to <= at
                                || from >= at + one.size
                                || (shares[i][j]
                                    && !kept[i]
                                    && !kept[j]
                                    && apart.as_ref().is_none_or(|blocked| !blocked[i][j])
                                    && to.min(at + one.size) - from.max(at) <= allowed(i, j))
                        })
                })
                .unwrap_or(0);
            offsets[i] = at;
            there.push((at, at + one.size, i));
            let end = at + one.size;
            let ends = &mut ends[one.heap];
            if let Err(spot) = ends.binary_search(&end) {
                ends.insert(spot, end);
            }
        }
        (offsets, placed)
    };
    // A heap's size for what is placed in it (as the heaps are made below).
    let heap_size = |there: &[(u64, u64, usize)]| {
        let top = there
            .iter()
            .map(|p| p.1)
            .max()
            .unwrap_or(0)
            .max(PAGE as u64)
            .next_multiple_of(PAGE as u64);
        let alignment = there
            .iter()
            .map(|p| ones[p.2].alignment)
            .max()
            .unwrap_or(PAGE as u64);
        top.next_multiple_of(alignment)
    };
    let (mut offsets, mut placed) = pack(shares);
    if most != Most::Off {
        let (common, own) = byte_counts.as_ref().unwrap();
        let most_shares = most_sharing(common, own);
        let (most_offsets, most_placed) = pack(&most_shares);
        let bytes = |placed: &[Vec<(u64, u64, usize)>]| {
            placed
                .iter()
                .map(|there| heap_size(there.as_slice()))
                .sum::<u64>()
        };
        let (now, then) = (bytes(&placed), bytes(&most_placed));
        // The pairs the rule keeps apart, and of them those the layout
        // without it overlaps.
        let (mut split, mut split_stacked) = (0u64, 0u64);
        for i in 0..ones.len() {
            for j in i + 1..ones.len() {
                if !shares[i][j] || most_shares[i][j] {
                    continue;
                }
                split += 1;
                let (a, b) = (&ones[i], &ones[j]);
                if a.heap == b.heap
                    && offsets[i] < offsets[j] + b.size
                    && offsets[j] < offsets[i] + a.size
                {
                    split_stacked += 1;
                }
            }
        }
        tracing::info!(
            "alias pool: {:#x}+{:#x}: overlapping only members that alias over at least half of the smaller one's \
             bytes on the console (LARP_ALIAS_SHARE_MOST {}) takes {} MB in its heap(s), against {} MB without it \
             ({:+} MB); it keeps apart {split} pairs that share memory on the console, {split_stacked} of them \
             overlapping without it; the layout made is {}",
            range.0,
            range.1 - range.0,
            if most == Most::On { "on" } else { "report" },
            then >> 20,
            now >> 20,
            (then as i64 - now as i64) >> 20,
            if most == Most::On {
                "the one by it"
            } else {
                "the one without it"
            },
        );
        if most == Most::On {
            (offsets, placed) = (most_offsets, most_placed);
        }
    }
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut spans: Vec<(u64, u64)> = Vec::new();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let alignment = there.iter().map(|p| ones[p.2].alignment).max().unwrap_or(PAGE as u64);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: heap_size(there),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        // The pool's members are the title's render targets and depth
        // buffers; with a host copy each they are committed and tagged by
        // `crate::resource` (`residency::for_texture_flags`), placed here
        // they take their heap's priority, which is the system's default
        // unless asked for (`residency::alias_pool`).
        if crate::residency::alias_pool() {
            let priority = crate::residency::Priority::Critical;
            let set = crate::residency::set_heap(&host.device, &heap, priority);
            tracing::info!(
                "alias pool: heap {n} of {:#x}+{:#x} ({} MB) {} (LARP_RESIDENCY_ALIAS_POOL)",
                range.0,
                range.1 - range.0,
                desc.SizeInBytes >> 20,
                if set {
                    format!(
                        "set to residency priority {:#x} (HIGH, the render targets')",
                        priority.raw().0 as u32
                    )
                } else {
                    "left at the system's priority (the system did not take one)".to_owned()
                }
            );
        }
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        held += desc.SizeInBytes;
        if crate::host::track_heap_addresses() {
            spans.push((heap_address(&host.device, &heap, flags[n]), desc.SizeInBytes));
        }
        heaps.push(heap);
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    tracing::debug!(
        "alias pool: {:#x}+{:#x} laid out on the host: {} members of {} with pages under them, {} MB with memory of its \
         own each, {} MB in {} heap(s), members overlapping only where the title has them share a page",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        heaps.len(),
    );
    let (mut sharers, mut apart, mut stacked) = (0u64, 0u64, 0u64);
    for i in 0..ones.len() {
        for j in i + 1..ones.len() {
            if !page_shares[i][j] {
                continue;
            }
            sharers += 1;
            if byte_shares[i][j] {
                continue;
            }
            apart += 1;
            let (a, b) = (&ones[i], &ones[j]);
            if a.heap == b.heap
                && offsets[i] < offsets[j] + b.size
                && offsets[j] < offsets[i] + a.size
            {
                stacked += 1;
            }
        }
    }
    let unaligned = ones
        .iter()
        .filter(|o| o.address % PAGE != 0 || o.end % PAGE != 0)
        .count();
    tracing::info!(
        "alias pool: {:#x}+{:#x} laid out on the host: {} members, {} MB in {} heap(s) ({} MB with memory of its own \
         each); pairs of members on one physical page of the title's {sharers}, {apart} of them only at bytes apart \
         on it (not aliased on the console), {stacked} of those overlapping here; members not on 64 KiB at their start \
         or end {unaligned}; members overlap where {} (LARP_ALIAS_SHARE_EXACT {}, LARP_ALIAS_SHARE_MOST {})",
        range.0,
        range.1 - range.0,
        ones.len(),
        held >> 20,
        heaps.len(),
        own >> 20,
        if most == Most::On {
            "they alias over at least half of the smaller one's bytes"
        } else if exact {
            "their bytes on a page meet"
        } else {
            "they share a page"
        },
        if exact { "on" } else { "off" },
        match most {
            Most::Off => "off",
            Most::Report => "report",
            Most::On => "on",
        },
    );
    if !rules.is_empty() {
        tracing::info!(
            kept = kept.iter().filter(|&&k| k).count(),
            mb = held >> 20,
            "alias pool: members kept apart by LARP_ALIAS_KEEP ({:?}), each with no overlap; the heap(s) above",
            rules,
        );
    }
    // Diagnostics: every member, in the order `i:` counts them (by address), for a bisect.
    #[cfg(feature = "diagnostics")]
    for (i, o) in ones.iter().enumerate() {
        tracing::info!(
            "alias pool member {i}: {:#x}, {}x{}x{} format {} flags {:#x}, heap {} at {:#x}+{:#x}{}",
            o.address,
            o.desc.Width,
            o.desc.Height,
            o.desc.DepthOrArraySize,
            o.desc.Format.0,
            o.desc.Flags.0,
            o.heap,
            offsets[i],
            o.size,
            if kept[i] { ", kept apart" } else { "" },
        );
    }
    let places = ones
        .iter()
        .enumerate()
        .map(|(i, o)| {
            (
                o.address,
                Place {
                    heap: o.heap,
                    offset: offsets[i],
                    desc: o.desc,
                    size: o.size,
                },
            )
        })
        .collect();
    Ok(Layout {
        range,
        placement,
        heaps,
        places,
        spans,
    })
}

/// Diagnostics: a heap's card address, read from a buffer placed at its start and let go at once
/// (D3D12 gives a heap none; a placed buffer's is the heap's plus its offset on the hosts there
/// are). 0 for a heap that takes no buffers, or where none could be placed.
fn heap_address(
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    heap: &ID3D12Heap,
    flags: D3D12_HEAP_FLAGS,
) -> u64 {
    if flags != D3D12_HEAP_FLAG_NONE && flags != D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS {
        return 0;
    }
    let desc = buffer_desc(PAGE as u64);
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours; a buffer at its start, never used and released here (it aliases
    // whatever is placed there, which no barrier needs as nothing reads or writes it).
    let placed = unsafe {
        device.CreatePlacedResource(
            heap,
            0,
            &desc,
            windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut made,
        )
    };
    // SAFETY: a plain query on a live buffer.
    placed
        .ok()
        .and(made)
        .map_or(0, |b| unsafe { b.GetGPUVirtualAddress() })
}

/// Diagnostics: the heaps of the last [`DROPPED_KEPT`] layouts dropped (the title freed their
/// reservation, or a new placement came): the reservation, each heap's address and bytes, and
/// when ([`crate::host::now_us`]). A dropped layout's heap lives on with its last resource.
static DROPPED: Mutex<std::collections::VecDeque<((usize, usize), Vec<(u64, u64)>, u64)>> =
    Mutex::new(std::collections::VecDeque::new());
const DROPPED_KEPT: usize = 32;

fn note_dropped(l: &Layout) {
    let mut d = DROPPED.lock().unwrap_or_else(|e| e.into_inner());
    if d.len() == DROPPED_KEPT {
        d.pop_front();
    }
    d.push_back((l.range, l.spans.clone(), crate::host::now_us()));
}

/// Diagnostics, for device-removed reports: whether host GPU address `va` lies in a heap of the
/// alias pool (of a layout alive: the members placed over that offset; or of one dropped lately,
/// and when). The state's lock is only tried.
pub(crate) fn near(va: u64) -> String {
    let mut text = String::new();
    match STATE.try_lock() {
        Ok(g) => {
            if let Some(s) = g.as_ref() {
                for l in &s.layouts {
                    for (n, &(gpu, bytes)) in l.spans.iter().enumerate() {
                        if gpu == 0 || !(gpu..gpu + bytes).contains(&va) {
                            continue;
                        }
                        let off = va - gpu;
                        let mut over: Vec<String> = l
                            .places
                            .iter()
                            .filter(|(_, p)| {
                                p.heap == n && (p.offset..p.offset + p.size).contains(&off)
                            })
                            .take(6)
                            .map(|(a, p)| {
                                format!(
                                    "{a:#x} {}x{} format {} flags {:#x} at {:#x}+{:#x}",
                                    p.desc.Width,
                                    p.desc.Height,
                                    p.desc.Format.0,
                                    p.desc.Flags.0,
                                    p.offset,
                                    p.size
                                )
                            })
                            .collect();
                        if over.is_empty() {
                            over.push("none (a gap)".to_owned());
                        }
                        text.push_str(&format!(
                            "; inside the alias pool's heap {n} {gpu:#x}+{bytes:#x} (reservation {:#x}+{:#x}), offset \
                             {off:#x}; members placed there: {}",
                            l.range.0,
                            l.range.1 - l.range.0,
                            over.join(", ")
                        ));
                    }
                }
            }
        }
        Err(_) => text.push_str("; alias pool: not looked at (its lock is held)"),
    }
    let now = crate::host::now_us();
    let d = DROPPED.lock().unwrap_or_else(|e| e.into_inner());
    for (range, spans, at) in d.iter().rev() {
        if let Some(&(gpu, bytes)) = spans
            .iter()
            .find(|&&(g, b)| g != 0 && (g..g + b).contains(&va))
        {
            text.push_str(&format!(
                "; inside a heap of an alias pool layout dropped {:.1} s ago: {gpu:#x}+{bytes:#x} (reservation \
                 {:#x}+{:#x}), offset {:#x}",
                now.saturating_sub(*at) as f64 / 1e6,
                range.0,
                range.1 - range.0,
                va - gpu
            ));
            break;
        }
    }
    if text.is_empty() {
        text.push_str("; in no heap of the alias pool (alive with a known address, or of a layout dropped lately)");
    }
    text
}

/// The bytes `[from, to)` covers of the page at `page`, as offsets in it.
fn in_page(page: usize, from: usize, to: usize) -> (u32, u32) {
    let start = from.max(page) - page;
    let end = to.min(page + PAGE).saturating_sub(page);
    (start as u32, end.max(start) as u32)
}

/// For `n` members, by the physical pages they lie on (each with the bytes
/// of it a member covers, [`in_page`]): which pairs share a page (`[0]`)
/// and which of them have bytes on one that meet (`[1]`, the console's
/// aliasing; module comment, "Pages or bytes").
fn sharing<'a>(
    pages: impl IntoIterator<Item = &'a Vec<(usize, (u32, u32))>>,
    n: usize,
) -> [Vec<Vec<bool>>; 2] {
    let mut page = vec![vec![false; n]; n];
    let mut bytes = vec![vec![false; n]; n];
    for there in pages {
        for &(i, a) in there {
            for &(j, b) in there {
                if i == j {
                    continue;
                }
                page[i][j] = true;
                if a.0 < b.1 && b.0 < a.1 {
                    bytes[i][j] = true;
                }
            }
        }
    }
    [page, bytes]
}

/// The bytes at which each pair meets over every physical page they share,
/// and each member's own bytes on those pages.
fn shared_bytes<'a>(
    pages: impl IntoIterator<Item = &'a Vec<(usize, (u32, u32))>>,
    n: usize,
) -> (Vec<Vec<u64>>, Vec<u64>) {
    let mut met = vec![vec![0u64; n]; n];
    let mut own = vec![0u64; n];
    for there in pages {
        for &(i, a) in there {
            own[i] += u64::from(a.1.saturating_sub(a.0));
            for &(j, b) in there {
                if i != j {
                    met[i][j] += u64::from(a.1.min(b.1).saturating_sub(a.0.max(b.0)));
                }
            }
        }
    }
    (met, own)
}

/// Which pairs alias on the console over at least half of the smaller one's
/// bytes on physical pages (module comment, "Most of a member").
fn most_sharing(met: &[Vec<u64>], own: &[u64]) -> Vec<Vec<bool>> {
    let n = own.len();
    (0..n)
        .map(|i| {
            (0..n)
                .map(|j| i != j && met[i][j] > 0 && 2 * met[i][j] >= own[i].min(own[j]))
                .collect()
        })
        .collect()
}

/// `LARP_ALIAS_SHARE_MOST` (module comment, "Most of a member").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Most {
    /// Unset: the layout as before, nothing said.
    Off,
    /// `report`: the layout as before, and a line of what the rule would
    /// add and split.
    Report,
    /// `1`: the layout by the rule, and the line.
    On,
}

/// [`Most`] as `LARP_ALIAS_SHARE_MOST` says (read once).
fn most() -> Most {
    static MOST: std::sync::OnceLock<Most> = std::sync::OnceLock::new();
    *MOST.get_or_init(|| {
        let most = parse_most(std::env::var("LARP_ALIAS_SHARE_MOST").ok().as_deref());
        tracing::info!(
            ?most,
            "alias pool: members overlap only where they alias over most of the smaller one (LARP_ALIAS_SHARE_MOST)"
        );
        most
    })
}

/// `LARP_ALIAS_SHARE_MOST`'s value: `report`, on (`1`, `on`, `true`, `yes`),
/// else off.
fn parse_most(value: Option<&str>) -> Most {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("report") => Most::Report,
        Some("1" | "on" | "true" | "yes") => Most::On,
        _ => Most::Off,
    }
}

/// A rule of `LARP_ALIAS_KEEP` ([`keep`]): which members of a layout overlap nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Keep {
    /// `ds`: textures with depth or stencil.
    Ds,
    /// `fmt:<n>`: textures of DXGI format `n` (as made on the host, a typeless one for depth).
    Format(i32),
    /// `w<=<px>`: textures at most this wide.
    WidthAtMost(u64),
    /// `addr:<hex>`: the member at this title address.
    Address(usize),
    /// `i:<from>-<to>`: the members of these indices in the layout, by address (the member
    /// dump's numbers, diagnostics builds).
    Index(usize, usize),
}

impl Keep {
    /// Whether member `i` of a layout, at title `address` and of host description `d`, is kept.
    fn takes(&self, i: usize, address: usize, d: &D3D12_RESOURCE_DESC) -> bool {
        let texture = d.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER;
        match *self {
            Keep::Ds => texture && (d.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL).0 != 0,
            Keep::Format(f) => texture && d.Format.0 == f,
            Keep::WidthAtMost(w) => texture && d.Width <= w,
            Keep::Address(a) => address == a,
            Keep::Index(from, to) => (from..=to).contains(&i),
        }
    }
}

/// `LARP_ALIAS_KEEP`'s rules, comma-separated: `ds`, `fmt:<n>`, `w<=<px>`, `addr:<hex>`,
/// `i:<from>-<to>`. One it does not read is left out.
fn parse_keep(value: Option<&str>) -> Vec<Keep> {
    value
        .unwrap_or("")
        .split(',')
        .filter_map(|r| {
            let r = r.trim().to_ascii_lowercase();
            if r == "ds" {
                return Some(Keep::Ds);
            }
            if let Some(v) = r.strip_prefix("fmt:") {
                return v.trim().parse().ok().map(Keep::Format);
            }
            if let Some(v) = r.strip_prefix("w<=") {
                return v.trim().parse().ok().map(Keep::WidthAtMost);
            }
            if let Some(v) = r.strip_prefix("addr:") {
                let v = v.trim();
                return usize::from_str_radix(v.strip_prefix("0x").unwrap_or(v), 16)
                    .ok()
                    .map(Keep::Address);
            }
            if let Some(v) = r.strip_prefix("i:") {
                let (from, to) = v.split_once('-')?;
                return Some(Keep::Index(
                    from.trim().parse().ok()?,
                    to.trim().parse().ok()?,
                ));
            }
            None
        })
        .collect()
}

/// `LARP_ALIAS_KEEP` (default empty): members of the pool's layouts that overlap nothing, for a
/// bisect of the pair behind the waterline's band (`tasks` OUTLINE-NOTES), and to keep that one
/// apart once found. Read once, said once.
fn keep() -> &'static [Keep] {
    static RULES: std::sync::OnceLock<Vec<Keep>> = std::sync::OnceLock::new();
    RULES.get_or_init(|| {
        let asked = std::env::var("LARP_ALIAS_KEEP").ok();
        let rules = parse_keep(asked.as_deref());
        if asked.as_deref().is_some_and(|a| !a.trim().is_empty()) {
            tracing::info!(
                asked = asked.as_deref().unwrap_or(""),
                ?rules,
                "alias pool: LARP_ALIAS_KEEP read"
            );
        }
        rules
    })
}

/// `LARP_ALIAS_DISCARD`: what a barrier that takes a member placed in the pool's heap from the
/// undefined layout without the discard flag gets (`crate::barriers`). D3D12 asks a placed render
/// target or depth texture that takes over aliased memory to be initialized (a discard, a clear
/// or a copy); without it the driver's compression data is the member's whose memory it was
/// (AMD: DCC and HTILE), and the pixels the title then leaves unwritten come out wrong. On the
/// console nothing is needed. A pale band on the waterline stayed with `LARP_ALIAS_SHARE_MOST=1`
/// and went with `LARP_ALIAS_SHARE=0` (`tasks` OUTLINE-NOTES).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Discard {
    /// Unset: passed as the title made it.
    Off,
    /// `report`: passed as made; each such member is said once ([`undiscarded`]).
    Report,
    /// `1`: said once, and given the discard flag.
    On,
}

/// [`Discard`] as `LARP_ALIAS_DISCARD` says (read once, said once).
pub(crate) fn discard() -> Discard {
    static MODE: std::sync::OnceLock<Discard> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_discard(std::env::var("LARP_ALIAS_DISCARD").ok().as_deref());
        tracing::info!(
            ?mode,
            "alias pool: members taken from the undefined layout without the discard flag (LARP_ALIAS_DISCARD)"
        );
        mode
    })
}

/// `LARP_ALIAS_DISCARD`'s value: `report`, on (`1`, `on`, `true`, `yes`), else off.
fn parse_discard(value: Option<&str>) -> Discard {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("report") => Discard::Report,
        Some("1" | "on" | "true" | "yes") => Discard::On,
        _ => Discard::Off,
    }
}

/// Whether the title object at `address` has its host copy's place in a layout of the pool
/// (shared memory, overlapping others).
pub(crate) fn placed_at(address: usize) -> bool {
    state()
        .as_ref()
        .is_some_and(|s| s.layouts.iter().any(|l| l.places.contains_key(&address)))
}

/// The members said by [`undiscarded`] (each once), and how many such barriers there were.
static UNDISCARDED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static UNDISCARDED_BARRIERS: AtomicU64 = AtomicU64::new(0);

/// A barrier took the member at `address` from the undefined layout without the discard flag:
/// counted, and said once for the member with its description, its place and the members it
/// overlaps in the heap (the pairs [`Discard`] is about).
pub(crate) fn undiscarded(address: usize) {
    UNDISCARDED_BARRIERS.fetch_add(1, Relaxed);
    {
        let mut said = UNDISCARDED.lock().unwrap_or_else(|e| e.into_inner());
        if said.contains(&address) {
            return;
        }
        said.push(address);
    }
    let g = state();
    let Some(s) = g.as_ref() else { return };
    let Some((layout, place)) = s
        .layouts
        .iter()
        .find_map(|l| l.places.get(&address).map(|p| (l, p)))
    else {
        return;
    };
    let (from, to) = (place.offset, place.offset + place.size);
    let mut over: Vec<(u64, usize, u64, u32)> = layout
        .places
        .iter()
        .filter(|(a, p)| {
            **a != address && p.heap == place.heap && p.offset < to && from < p.offset + p.size
        })
        .map(|(&a, p)| (p.offset, a, p.size, p.desc.Format.0 as u32))
        .collect();
    over.sort_unstable();
    let shown: Vec<String> = over
        .iter()
        .take(8)
        .map(|&(o, a, n, f)| format!("{a:#x} at {o:#x}+{n:#x} format {f}"))
        .collect();
    let d = &place.desc;
    tracing::info!(
        "alias pool: a member taken from the undefined layout without the discard flag ({:?}, LARP_ALIAS_DISCARD; \
         {} such barriers so far): {address:#x}, {}x{}x{} mips {} format {} flags {:#x}, heap {} at {:#x}+{:#x}; \
         it overlaps {} members there: {}",
        discard(),
        UNDISCARDED_BARRIERS.load(Relaxed),
        d.Width,
        d.Height,
        d.DepthOrArraySize,
        d.MipLevels,
        d.Format.0,
        d.Flags.0,
        place.heap,
        place.offset,
        place.size,
        over.len(),
        shown.join(", "),
    );
}

/// `LARP_ALIAS_SHARE_EXACT=1` (read once; off by default until measured):
/// members overlap only where their bytes on a page meet (module comment,
/// "Pages or bytes").
fn exact() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_ALIAS_SHARE_EXACT")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"));
        tracing::info!(on, "alias pool: members overlap only where their bytes on a page meet (LARP_ALIAS_SHARE_EXACT)");
        on
    })
}

/// `LARP_ALIAS_OVERLAP_LIMIT=1` (read once, off by default).
fn alias_overlap_limit() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_ALIAS_OVERLAP_LIMIT")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"));
        tracing::info!(on, "alias pool: common-byte overlap limit (LARP_ALIAS_OVERLAP_LIMIT)");
        on
    })
}

/// Scale the common console bytes to the host size of each member and take
/// the smaller result.
fn allowed_overlap(common: u64, bytes_a: u64, size_a: u64, bytes_b: u64, size_b: u64) -> u64 {
    let scaled = |bytes: u64, size: u64| {
        (u128::from(common.min(bytes)) * u128::from(size) / u128::from(bytes.max(1))) as u64
    };
    scaled(bytes_a, size_a).min(scaled(bytes_b, size_b))
}

// AMER / upstream PR #443 (shoreline), VODKA #729
/// Quick format/dimension/flag check for the shoreline RGBA32F UAV and
/// R11G11B10_FLOAT RT+UAV pair (PR #443, rison1337; issues #295 / #322 / #1816).
fn is_shoreline_float_pair(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    };
    let (storage, target) = match (a.Format, b.Format) {
        (DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R11G11B10_FLOAT) => (a, b),
        (DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT) => (b, a),
        _ => return false,
    };
    storage.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && target.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && storage.Flags == D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        && target.Flags == (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
}

/// The shoreline pass writes an RGBA32F UAV (691c456b95e4519f) and later
/// samples it (ee153b918d4ef2c9). A packed-float render target aliases
/// part of it on the console. On D3D12 those textures have opaque native
/// layouts: even matching guest page offsets leaves a blue fringe (#322/#1816).
fn incompatible_float_alias(
    (a, bytes_a): (&D3D12_RESOURCE_DESC, u64),
    (b, bytes_b): (&D3D12_RESOURCE_DESC, u64),
    common: u64,
) -> bool {
    if common >= bytes_a && common >= bytes_b {
        return false;
    }
    is_shoreline_float_pair(a, b)
}

// This pool only places textures. Keep the tiled rule with its regression tests.
#[cfg(test)]
/// Cross-format HDR writes through partially shared tiles can leave bright
/// fringes on foliage and water (VODKA #729, adwen-007). Check descriptors
/// before walking page spans; only equal-sized allocations can fully overlap.
fn incompatible_tiled_2d_pair(
    (a, bytes_a): (&D3D12_RESOURCE_DESC, u64),
    (b, bytes_b): (&D3D12_RESOURCE_DESC, u64),
    common: impl FnOnce() -> u64,
) -> bool {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    };

    if a.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || b.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D {
        return false;
    }
    if a.Format == b.Format {
        return false;
    }
    let rw = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let is_hdr_float_rw = |d: &D3D12_RESOURCE_DESC| {
        (d.Flags & rw).0 != 0
            && matches!(
                d.Format,
                DXGI_FORMAT_R11G11B10_FLOAT
                    | DXGI_FORMAT_R16G16B16A16_FLOAT
                    | DXGI_FORMAT_R32G32B32A32_FLOAT
            )
    };
    is_hdr_float_rw(a) && is_hdr_float_rw(b) && (bytes_a != bytes_b || common() < bytes_a)
}

#[cfg(test)]
mod sharing_tests {
    use super::{incompatible_float_alias, incompatible_tiled_2d_pair};
    use super::{Most, PAGE, allowed_overlap, in_page, most_sharing, parse_most, shared_bytes, sharing};

    #[test]
    fn shoreline_float_views_cannot_share_a_partial_allocation() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        let storage = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let target = D3D12_RESOURCE_DESC {
            Format: DXGI_FORMAT_R11G11B10_FLOAT,
            Flags: storage.Flags | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..storage
        };
        let full = 4 << 20;
        let part = 960 << 10;
        assert!(incompatible_float_alias((&storage, full), (&target, part), part));
        assert!(incompatible_float_alias((&target, part), (&storage, full), part));
        assert!(incompatible_float_alias((&storage, full), (&target, full), part));
        assert!(!incompatible_float_alias((&storage, full), (&target, full), full));
        assert!(incompatible_tiled_2d_pair((&storage, full), (&target, part), || part));
        assert!(!incompatible_tiled_2d_pair((&storage, full), (&target, full), || full));
        let mask = D3D12_RESOURCE_DESC { Format: DXGI_FORMAT_R8_UNORM, ..target };
        assert!(!incompatible_float_alias((&storage, full), (&mask, part), part));
        let sampled = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..target };
        assert!(!incompatible_float_alias((&storage, full), (&sampled, part), part));
    }

    #[test]
    fn tiled_hdr_float_cross_format_pairs_cannot_partially_alias() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        let hdr16 = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let hdr11 = D3D12_RESOURCE_DESC {
            Format: DXGI_FORMAT_R11G11B10_FLOAT,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..hdr16
        };
        let full = 4 << 20;
        let part = 2 << 20;
        assert!(incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, full), || part));
        assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, full), || full));
        assert!(incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, part), || part));
        assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&hdr16, part), || panic!("unneeded page scan")));
        let volume = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..hdr11 };
        let r8 = D3D12_RESOURCE_DESC { Format: DXGI_FORMAT_R8_UNORM, ..hdr11 };
        let sampled = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..hdr11 };
        for other in [r8, sampled, volume] {
            assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&other, full), || panic!("unneeded page scan")));
        }
        // Placed heaps retain the narrower shoreline rule.
        assert!(!incompatible_float_alias((&hdr16, full), (&hdr11, part), part));
    }

    #[test]
    fn allowed_overlap_scales_common_console_bytes_to_host_size() {
        assert_eq!(allowed_overlap(1 << 20, 4 << 20, 4 << 20, 2 << 20, 3 << 20), 1 << 20);
        assert_eq!(allowed_overlap(0, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 0);
        assert_eq!(allowed_overlap(2 << 20, 2 << 20, 4 << 20, 2 << 20, 2 << 20), 2 << 20);
        assert_eq!(allowed_overlap(7, 0, 12, 7, 14), 0);
        assert_eq!(allowed_overlap(1, 3, 10, 2, 9), 3);
        assert_eq!(allowed_overlap(u64::MAX, u64::MAX, u64::MAX, 1, u64::MAX), u64::MAX);
    }

    #[test]
    fn members_alias_over_most_of_the_smaller_one_or_not() {
        let whole = (0, PAGE as u32);
        // 0 (two pages) and 1 (one page) share all of 1; 0 and 2 (two
        // pages) share one of 2's two pages, half of it; 3 (four pages)
        // shares one of its pages with 2's second, a quarter of 3 and half
        // of 2; 4 meets 0 at 0x1000 bytes of a page only.
        let p0 = vec![(0, whole), (1, whole)];
        let p1 = vec![(0, whole), (2, whole), (4, (0, 0x1000))];
        let p2 = vec![(2, whole), (3, whole)];
        let p3 = vec![(3, whole)];
        let p4 = vec![(3, whole)];
        let p5 = vec![(3, whole)];
        let (common, own) = shared_bytes([&p0, &p1, &p2, &p3, &p4, &p5], 5);
        let most = most_sharing(&common, &own);
        assert!(most[0][1] && most[1][0]);
        assert!(most[0][2] && most[2][0]);
        assert!(most[2][3] && most[3][2]);
        assert!(most[0][4] && most[4][0], "all of 4's bytes meet 0");
        assert!(!most[1][2] && !most[1][3] && !most[0][3]);
        assert!((0..5).all(|i| !most[i][i]));
        // A pair on one page at a member's end: 0x10000 of 0x40000 bytes
        // of the smaller one.
        let q0 = vec![(0, whole), (1, whole)];
        let q1 = vec![(1, whole)];
        let q2 = vec![(1, whole)];
        let q3 = vec![(1, whole)];
        let r0 = vec![(0, whole)];
        let r1 = vec![(0, whole)];
        let r2 = vec![(0, whole)];
        let (common, own) = shared_bytes([&q0, &q1, &q2, &q3, &r0, &r1, &r2], 2);
        let most = most_sharing(&common, &own);
        assert!(
            !most[0][1] && !most[1][0],
            "a quarter of the smaller one is not most of it"
        );
    }

    #[test]
    fn the_keep_rules_read_as_written() {
        use super::{Keep, parse_keep};
        assert_eq!(
            parse_keep(Some(
                "ds, fmt:19,w<=640 ,addr:0x12d4400000,i:10-20,nonsense"
            )),
            vec![
                Keep::Ds,
                Keep::Format(19),
                Keep::WidthAtMost(640),
                Keep::Address(0x12d4400000),
                Keep::Index(10, 20),
            ]
        );
        assert_eq!(
            parse_keep(Some("addr:12d4400000")),
            vec![Keep::Address(0x12d4400000)]
        );
        assert!(parse_keep(None).is_empty());
        assert!(parse_keep(Some("")).is_empty());
        assert!(parse_keep(Some("i:5")).is_empty());
    }

    #[test]
    fn the_discard_switch_says_report_on_or_off() {
        use super::{Discard, parse_discard};
        assert_eq!(parse_discard(Some("report")), Discard::Report);
        assert_eq!(parse_discard(Some("1")), Discard::On);
        assert_eq!(parse_discard(Some(" ON ")), Discard::On);
        assert_eq!(parse_discard(Some("0")), Discard::Off);
        assert_eq!(parse_discard(None), Discard::Off);
    }

    #[test]
    fn the_switch_says_report_on_or_off() {
        assert_eq!(parse_most(Some("report")), Most::Report);
        assert_eq!(parse_most(Some(" Report ")), Most::Report);
        assert_eq!(parse_most(Some("1")), Most::On);
        assert_eq!(parse_most(Some("on")), Most::On);
        assert_eq!(parse_most(Some("0")), Most::Off);
        assert_eq!(parse_most(Some("")), Most::Off);
        assert_eq!(parse_most(None), Most::Off);
    }

    #[test]
    fn a_range_covers_its_bytes_of_each_page() {
        let p = 0x10_0000;
        assert_eq!(in_page(p, p, p + PAGE), (0, PAGE as u32));
        assert_eq!(in_page(p, p + 0x100, p + 0x900), (0x100, 0x900));
        assert_eq!(in_page(p, p - 0x1000, p + 0x200), (0, 0x200));
        assert_eq!(in_page(p, p + 0x8000, p + 3 * PAGE), (0x8000, PAGE as u32));
    }

    #[test]
    fn members_alias_only_where_their_bytes_on_a_page_meet() {
        let whole = (0, PAGE as u32);
        // 0 and 1 on one page at bytes apart; 1 and 2 at bytes that meet; 3
        // and 0 on another page, all of it.
        let one = vec![
            (0, (0, 0x4000)),
            (1, (0x4000, 0x8000)),
            (2, (0x6000, 0x7000)),
        ];
        let other = vec![(0, whole), (3, whole)];
        let [page, bytes] = sharing([&one, &other], 4);
        assert!(page[0][1] && page[1][0] && !bytes[0][1] && !bytes[1][0]);
        assert!(page[1][2] && bytes[1][2] && bytes[2][1]);
        assert!(page[0][3] && bytes[0][3]);
        assert!(!page[1][3] && !bytes[1][3]);
        assert!((0..4).all(|i| !page[i][i] && !bytes[i][i]));
    }
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
    );
}
